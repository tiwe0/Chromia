//! Offline integration tests for W3C Media Source Extensions (`MediaSource`,
//! `SourceBuffer`, `SourceBufferList`), `URL.createObjectURL(MediaSource)`,
//! `URL.revokeObjectURL(url)`, `HTMLMediaElement` attachment/detachment,
//! warm-reuse cleanup, zero-footprint stealth, and V8 158 weak-slot disposal.
//! Also how long `blob:` addresses are valid.

use chromia::Page;
use chromia::js_runtime::extensions::worker_ext::get_blob_bytes;
use chromia::stealth::presets::chrome_160_windows;
use serde_json::{Value, json};
use std::time::Duration;

async fn build_video_page(url: &str) -> Page {
    Page::with_profile(
        "<!doctype html><html><body><video id='v'></video></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page")
}

async fn eval_async_json(page: &mut Page, async_body: &str) -> Value {
    let script = format!(
        r#"(async () => {{
            try {{
                const value = await (async () => {{ {async_body} }})();
                globalThis.__mseTestOut = JSON.stringify({{ ok: true, value }});
            }} catch (e) {{
                globalThis.__mseTestOut = JSON.stringify({{ ok: false, err: String(e && e.stack ? e.stack : e) }});
            }}
        }})()"#
    );
    page.evaluate_async(&script, Duration::from_secs(5))
        .await
        .expect("evaluate_async should succeed");
    let raw = page
        .evaluate("(() => { const r = globalThis.__mseTestOut || 'null'; delete globalThis.__mseTestOut; return r; })()")
        .expect("read async result");
    let parsed: Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"));
    assert_eq!(parsed["ok"], true, "JS threw error: {parsed:#}");
    parsed["value"].clone()
}

#[tokio::test]
async fn create_object_url_accepts_media_source_and_rejects_invalid_args() {
    let mut page = build_video_page("https://www.tiktok.com/@demo/video/123").await;
    let res = eval_async_json(
        &mut page,
        r#"
        const msUrl = URL.createObjectURL(new MediaSource());
        const blobUrl = URL.createObjectURL(new Blob(['hello'], { type: 'text/plain' }));
        const re = /^blob:https:\/\/www\.tiktok\.com\/[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
        const badErrors = [{}, null, undefined, 123, 'not-a-blob'].map((bad) => {
            try { URL.createObjectURL(bad); return 'no-throw'; }
            catch (e) { return `${e.name}:${e.message.includes('Overload resolution failed')}`; }
        });
        URL.revokeObjectURL(msUrl);
        URL.revokeObjectURL(blobUrl);
        return { msMatches: re.test(msUrl), blobMatches: re.test(blobUrl), distinct: msUrl !== blobUrl, badErrors };
        "#,
    )
    .await;
    assert_eq!(res["msMatches"], true, "res: {res:#}");
    assert_eq!(res["blobMatches"], true, "res: {res:#}");
    assert_eq!(res["distinct"], true, "res: {res:#}");
    assert_eq!(res["badErrors"], json!(vec!["TypeError:true"; 5]));

    let mut opaque = build_video_page("about:blank").await;
    let opaque_ok = eval_async_json(
        &mut opaque,
        r#"
        const u = URL.createObjectURL(new MediaSource());
        const ok = /^blob:null\/[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(u);
        URL.revokeObjectURL(u);
        return ok;
        "#,
    )
    .await;
    assert_eq!(opaque_ok, true);
}

#[tokio::test]
async fn mse_full_lifecycle_sourceopen_sourcebuffer_append_endofstream_and_detach() {
    let mut page = build_video_page("https://www.tiktok.com/player").await;
    let res = eval_async_json(
        &mut page,
        r#"
        const video = document.getElementById('v');
        const ms = new MediaSource();
        const catchName = (fn) => { try { fn(); return ''; } catch (e) { return e.name; } };
        const initialReadyState = ms.readyState;
        const closedErr = catchName(() => ms.addSourceBuffer('video/mp4; codecs="avc1.42E01E"'));

        const openEvents = [];
        const openPromise = new Promise((resolve) => {
            ms.onsourceopen = (ev) => openEvents.push(`prop:${ms.readyState}:${ev.isTrusted}`);
            ms.addEventListener('sourceopen', (ev) => {
                openEvents.push(`listener:${ms.readyState}:${ev.isTrusted}`);
                resolve();
            }, { once: true });
        });
        video.src = URL.createObjectURL(ms);
        const syncReadyStateAfterSrc = ms.readyState;
        await openPromise;
        const initialOpenEvents = openEvents.slice();
        ms.onsourceopen = null;

        const emptyErr = catchName(() => ms.addSourceBuffer(''));
        const unsupportedErr = catchName(() => ms.addSourceBuffer('video/x-bogus'));

        let addSbEvents = 0;
        ms.sourceBuffers.addEventListener('addsourcebuffer', () => { addSbEvents += 1; });
        const sb = ms.addSourceBuffer('video/mp4; codecs="avc1.42E01E"');
        const sbOk = sb instanceof SourceBuffer
            && ms.sourceBuffers.length === 1 && ms.sourceBuffers[0] === sb
            && ms.activeSourceBuffers.length === 1 && ms.activeSourceBuffers[0] === sb
            && [...ms.sourceBuffers][0] === sb;

        ms.duration = 12.5;
        const durationSynced = ms.duration === 12.5 && video.duration === 12.5;
        ms.setLiveSeekableRange(0, 10);
        ms.clearLiveSeekableRange();

        const sbLog = [];
        const appendDone = new Promise((resolve) => {
            sb.addEventListener('updatestart', (ev) => sbLog.push(`start:${sb.updating}:${ev.isTrusted}`), { once: true });
            sb.addEventListener('update', (ev) => sbLog.push(`update:${sb.updating}:${ev.isTrusted}`), { once: true });
            sb.addEventListener('updateend', (ev) => { sbLog.push(`end:${sb.updating}:${ev.isTrusted}`); resolve(); }, { once: true });
        });
        sb.appendBuffer(new Uint8Array([0, 0, 0, 24, 102, 116, 121, 112]));
        const updatingDuringAppend = sb.updating;
        const concurrentErr = catchName(() => sb.appendBuffer(new Uint8Array([1, 2])));
        await appendDone;

        const removeDone = new Promise((r) => sb.addEventListener('updateend', r, { once: true }));
        sb.remove(0, 1);
        await removeDone;

        const endedPromise = new Promise((r) => ms.addEventListener('sourceended', (ev) => r(`${ms.readyState}:${ev.isTrusted}`), { once: true }));
        ms.endOfStream();
        const endedInfo = await endedPromise;

        // appendBuffer while 'ended' re-opens; abort() cancels in-flight update.
        const reopenPromise = new Promise((r) => ms.addEventListener('sourceopen', () => r(ms.readyState), { once: true }));
        const abortDone = new Promise((resolve) => {
            const evs = [];
            sb.addEventListener('abort', () => evs.push('abort'), { once: true });
            sb.addEventListener('updateend', () => { evs.push('updateend'); resolve(evs); }, { once: true });
        });
        sb.appendBuffer(new ArrayBuffer(8));
        sb.abort();
        const [reopenState, abortEvents] = await Promise.all([reopenPromise, abortDone]);

        let removeSbEvents = 0;
        ms.sourceBuffers.addEventListener('removesourcebuffer', () => { removeSbEvents += 1; });
        ms.removeSourceBuffer(sb);
        const doubleRemoveErr = catchName(() => ms.removeSourceBuffer(sb));
        ms.addSourceBuffer('audio/mp4; codecs="mp4a.40.2"');

        const closePromise = new Promise((r) => ms.addEventListener('sourceclose', (ev) => r(`${ms.readyState}:${ev.isTrusted}`), { once: true }));
        video.src = '';
        const closedSyncState = ms.readyState;
        const buffersAfterDetach = ms.sourceBuffers.length + ms.activeSourceBuffers.length;
        const closeInfo = await closePromise;

        return {
            initialReadyState, closedErr, syncReadyStateAfterSrc, initialOpenEvents,
            emptyErr, unsupportedErr, addSbEvents, sbOk, durationSynced,
            updatingDuringAppend, concurrentErr, sbLog, endedInfo,
            reopenState, abortEvents, removeSbEvents, doubleRemoveErr,
            closedSyncState, buffersAfterDetach,
            durationNaNAfterDetach: Number.isNaN(ms.duration), closeInfo,
        };
        "#,
    )
    .await;

    assert_eq!(res["initialReadyState"], "closed");
    assert_eq!(res["closedErr"], "InvalidStateError");
    assert_eq!(res["syncReadyStateAfterSrc"], "closed");
    assert_eq!(
        res["initialOpenEvents"],
        json!(["prop:open:true", "listener:open:true"])
    );
    assert_eq!(res["emptyErr"], "TypeError");
    assert_eq!(res["unsupportedErr"], "NotSupportedError");
    assert!(res["addSbEvents"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(res["sbOk"], true);
    assert_eq!(res["durationSynced"], true);
    assert_eq!(res["updatingDuringAppend"], true);
    assert_eq!(res["concurrentErr"], "InvalidStateError");
    assert_eq!(
        res["sbLog"],
        json!(["start:true:true", "update:false:true", "end:false:true"])
    );
    assert_eq!(res["endedInfo"], "ended:true");
    assert_eq!(res["reopenState"], "open");
    assert_eq!(res["abortEvents"], json!(["abort", "updateend"]));
    assert!(res["removeSbEvents"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(res["doubleRemoveErr"], "NotFoundError");
    assert_eq!(res["closedSyncState"], "closed");
    assert_eq!(res["buffersAfterDetach"], 0);
    assert_eq!(res["durationNaNAfterDetach"], true);
    assert_eq!(res["closeInfo"], "closed:true");
}

#[tokio::test]
async fn mse_attachment_variants_single_attachment_and_revoke() {
    let mut page = build_video_page("https://example.com/mse").await;
    let res = eval_async_json(
        &mut page,
        r#"
        const waitTick = () => new Promise((r) => setTimeout(r, 15));
        const waitEv = (t, name) => new Promise((r) => t.addEventListener(name, () => r(t.readyState), { once: true }));

        // 1. Revoked URL must NOT attach.
        const msRev = new MediaSource();
        let revOpened = false;
        msRev.addEventListener('sourceopen', () => { revOpened = true; });
        const revUrl = URL.createObjectURL(msRev);
        URL.revokeObjectURL(revUrl);
        document.createElement('video').src = revUrl;
        await waitTick();

        // 2. Single-attachment + revoke inside sourceopen (xgplayer pattern).
        const msSingle = new MediaSource();
        let singleOpens = 0;
        let sbInsideOpen = false;
        const singleUrl = URL.createObjectURL(msSingle);
        const singleDone = new Promise((resolve) => {
            msSingle.addEventListener('sourceopen', () => {
                singleOpens += 1;
                URL.revokeObjectURL(singleUrl);
                sbInsideOpen = msSingle.addSourceBuffer('video/mp4') instanceof SourceBuffer;
                resolve();
            });
        });
        const [v1, v2] = [document.createElement('video'), document.createElement('video')];
        v1.src = singleUrl;
        v2.src = singleUrl;
        await singleDone;
        v2.src = '';
        await waitTick();
        const singleStillOpen = msSingle.readyState === 'open';
        v1.src = '';
        await waitTick();

        const msAttr = new MediaSource();
        const vAttr = document.createElement('video');
        const attrOpen = waitEv(msAttr, 'sourceopen');
        vAttr.setAttribute('src', URL.createObjectURL(msAttr));
        const attrOpenState = await attrOpen;
        const attrClose = waitEv(msAttr, 'sourceclose');
        vAttr.removeAttribute('src');
        const attrCloseState = await attrClose;

        // 4. <source src="blob:..."> + video.load()
        const msSrc = new MediaSource();
        const srcUrl = URL.createObjectURL(msSrc);
        const vSrc = document.createElement('video');
        const srcEl = document.createElement('source');
        srcEl.setAttribute('src', srcUrl);
        srcEl.setAttribute('type', 'video/mp4');
        vSrc.appendChild(srcEl);
        const srcOpen = waitEv(msSrc, 'sourceopen');
        vSrc.load();
        const srcOpenState = await srcOpen;

        // 5. video.srcObject = ms + null, and 6. new Audio(url)
        const msObj = new MediaSource();
        const vObj = document.createElement('video');
        const objOpen = waitEv(msObj, 'sourceopen');
        vObj.srcObject = msObj;
        const objOpenState = await objOpen;
        const objClose = waitEv(msObj, 'sourceclose');
        vObj.srcObject = null;
        const objCloseState = await objClose;
        const msAudio = new MediaSource();
        const audioOpen = waitEv(msAudio, 'sourceopen');
        const audio = new Audio(URL.createObjectURL(msAudio));
        const audioOpenState = await audioOpen;

        return {
            revokedOk: !revOpened && msRev.readyState === 'closed',
            singleOk: singleOpens === 1 && sbInsideOpen && singleStillOpen && msSingle.readyState === 'closed',
            attrOk: attrOpenState === 'open' && attrCloseState === 'closed',
            sourceElOk: srcOpenState === 'open' && vSrc.currentSrc === srcUrl,
            srcObjectOk: objOpenState === 'open' && objCloseState === 'closed',
            audioOk: audioOpenState === 'open' && audio instanceof HTMLAudioElement,
        };
        "#,
    )
    .await;

    for key in [
        "revokedOk",
        "singleOk",
        "attrOk",
        "sourceElOk",
        "srcObjectOk",
        "audioOk",
    ] {
        assert_eq!(res[key], true, "{key} failed in {res:#}");
    }
}

#[tokio::test]
async fn mse_zero_footprint_warm_reuse_and_clean_isolate_drop() {
    let mut page = build_video_page("https://example.com/clean").await;
    let stealth = eval_async_json(
        &mut page,
        r#"
        const before = new Set(Reflect.ownKeys(window).map(String));
        const ms = new MediaSource();
        const url = URL.createObjectURL(ms);
        const opened = new Promise((r) => ms.addEventListener('sourceopen', r, { once: true }));
        document.getElementById('v').src = url;
        await opened;
        const sb = ms.addSourceBuffer('video/mp4; codecs="avc1.42E01E"');
        const done = new Promise((r) => sb.addEventListener('updateend', r, { once: true }));
        sb.appendBuffer(new Uint8Array([1, 2, 3, 4]));
        await done;
        const after = Reflect.ownKeys(window).map(String);
        return { url, leaked: after.filter((k) => !before.has(k)), internalKeys: after.filter((k) => /__bo_|chromia|MediaSourceUrl/i.test(k)) };
        "#,
    )
    .await;
    assert_eq!(stealth["leaked"], json!([]));
    assert_eq!(stealth["internalKeys"], json!([]));
    let stale_url = stealth["url"].as_str().expect("blob url").to_string();

    page.reset_for_reuse();
    page.reload_html(
        "<!doctype html><html><body><video id='v'></video></body></html>",
        "https://example.com/after-reuse",
    );
    let reused_ok = eval_async_json(
        &mut page,
        &format!(
            "document.getElementById('v').src = {stale_url:?}; \
             const liveUrl = URL.createObjectURL(new MediaSource()); \
             await new Promise((r) => setTimeout(r, 10)); \
             return liveUrl.startsWith('blob:https://example.com/');"
        ),
    )
    .await;
    assert_eq!(reused_ok, true);
    drop(page);
}

/// Most scripts never revoke the addresses that they make.
#[tokio::test]
async fn blob_addresses_end_with_their_page() {
    const PAGE: &str = "<!doctype html><title>x</title>";
    const MAKE: &str = "URL.createObjectURL(new Blob(['hello']))";
    let is_there = |address: &str| get_blob_bytes(address).is_some();

    let mut page = build_video_page("https://example.com/").await;
    let first = page.evaluate(MAKE).expect("first address");
    let revoked = page.evaluate(MAKE).expect("second address");
    page.evaluate(&format!("URL.revokeObjectURL({revoked:?})"))
        .expect("revoke");
    assert!(is_there(&first) && !is_there(&revoked));

    page.reset_for_reuse();
    assert!(!is_there(&first), "the next page began");
    page.reload_html(PAGE, "https://example.com/next");
    let next = page.evaluate(MAKE).expect("address of the next page");
    let other = {
        let mut page = build_video_page("https://example.com/").await;
        page.evaluate(MAKE).expect("address of another page")
    };
    assert!(is_there(&next) && !is_there(&other));
    drop(page);
    assert!(!is_there(&next), "the page was closed");
}

#[tokio::test]
async fn mse_round1_regressions_abort_append_current_src_and_sync_reattach() {
    let mut page = build_video_page("https://example.com/regressions").await;
    let res = eval_async_json(
        &mut page,
        r#"
        const waitTick = () => new Promise((r) => setTimeout(r, 20));

        // 1. Seek pattern: `sb.appendBuffer(a); sb.abort(); sb.appendBuffer(b);`
        // Stale abort/updateend MUST NOT fire while `b` is updating.
        const v1 = document.createElement('video');
        const ms1 = new MediaSource();
        const open1 = new Promise((r) => ms1.addEventListener('sourceopen', r, { once: true }));
        v1.src = URL.createObjectURL(ms1);
        await open1;
        const sb = ms1.addSourceBuffer('video/mp4; codecs="avc1.42E01E"');
        const seekEvents = [];
        let updateEndWhileUpdating = false;
        const seekDone = new Promise((resolve) => {
            sb.addEventListener('abort', () => seekEvents.push(`abort:${sb.updating}`));
            sb.addEventListener('updatestart', () => seekEvents.push(`start:${sb.updating}`));
            sb.addEventListener('update', () => seekEvents.push(`update:${sb.updating}`));
            sb.addEventListener('updateend', () => {
                if (sb.updating) updateEndWhileUpdating = true;
                seekEvents.push(`end:${sb.updating}`);
                resolve();
            });
        });
        sb.appendBuffer(new Uint8Array([1, 2, 3]));
        sb.abort();
        sb.appendBuffer(new Uint8Array([4, 5, 6]));
        await seekDone;
        await waitTick();

        // Also ensure silent detach after `sb.abort()` suppresses stale abort/updateend.
        const staleDetachEvents = [];
        sb.addEventListener('abort', () => staleDetachEvents.push('abort'));
        sb.addEventListener('updateend', () => staleDetachEvents.push('updateend'));
        sb.appendBuffer(new Uint8Array([7, 8]));
        sb.abort();
        v1.src = '';
        await waitTick();

        // 2. `currentSrc` must be "" when `srcObject` is active even if `src` attr is set.
        const v2 = document.createElement('video');
        v2.src = 'https://example.com/a.mp4';
        const srcBeforeObj = v2.currentSrc;
        const ms2 = new MediaSource();
        const open2 = new Promise((r) => ms2.addEventListener('sourceopen', r, { once: true }));
        v2.srcObject = ms2;
        const srcWithObj = v2.currentSrc;
        await open2;
        v2.srcObject = null;
        await waitTick();

        // 3a. Synchronous detach + reattach emits ["sourceclose:closed", "sourceopen:open"].
        const v3 = document.createElement('video');
        const ms3 = new MediaSource();
        const firstOpen = new Promise((r) => ms3.addEventListener('sourceopen', r, { once: true }));
        v3.src = URL.createObjectURL(ms3);
        await firstOpen;
        const reattachLog = [];
        const reattachDone = new Promise((resolve) => {
            ms3.addEventListener('sourceclose', () => reattachLog.push(`sourceclose:${ms3.readyState}`), { once: true });
            ms3.addEventListener('sourceopen', () => {
                reattachLog.push(`sourceopen:${ms3.readyState}`);
                resolve();
            }, { once: true });
        });
        v3.src = '';
        v3.src = URL.createObjectURL(ms3);
        await reattachDone;

        // 3b. Clearing `video.src = ""` BEFORE initial `sourceopen` suppresses both events.
        const v4 = document.createElement('video');
        const ms4 = new MediaSource();
        const cancelledLog = [];
        ms4.addEventListener('sourceopen', () => cancelledLog.push('sourceopen'));
        ms4.addEventListener('sourceclose', () => cancelledLog.push('sourceclose'));
        v4.src = URL.createObjectURL(ms4);
        v4.src = '';
        await waitTick();

        return {
            seekEvents,
            updateEndWhileUpdating,
            staleDetachEvents,
            srcBeforeObj,
            srcWithObj,
            reattachLog,
            cancelledLog,
            ms4State: ms4.readyState,
        };
        "#,
    )
    .await;

    assert_eq!(res["updateEndWhileUpdating"], false, "res: {res:#}");
    assert_eq!(
        res["seekEvents"],
        json!(["start:true", "update:false", "end:false"]),
        "res: {res:#}"
    );
    assert_eq!(res["staleDetachEvents"], json!([]), "res: {res:#}");
    assert_eq!(res["srcBeforeObj"], "https://example.com/a.mp4");
    assert_eq!(res["srcWithObj"], "");
    assert_eq!(
        res["reattachLog"],
        json!(["sourceclose:closed", "sourceopen:open"]),
        "res: {res:#}"
    );
    assert_eq!(res["cancelledLog"], json!([]), "res: {res:#}");
    assert_eq!(res["ms4State"], "closed");
}
