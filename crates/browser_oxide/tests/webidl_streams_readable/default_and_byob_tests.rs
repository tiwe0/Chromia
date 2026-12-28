//! Default `ReadableStream` + `ReadableStreamDefaultReader` +
//! `ReadableStreamDefaultController` and Byte `ReadableStream` (`type: "bytes"`)
//! + `ReadableStreamBYOBReader` + `ReadableByteStreamController` +
//! `ReadableStreamBYOBRequest` tests.

use crate::{eval_async_json, page_with_html};

#[tokio::test]
async fn default_stream_lifecycle_backpressure_release_and_cancel() {
    let mut page = page_with_html("<!doctype html><html><body></body></html>").await;
    let out = eval_async_json(
        &mut page,
        r#"
        // 1. Async pull + custom size backpressure + desiredSize tracking
        const desiredLog = [];
        let pullCount = 0;
        const rs = new ReadableStream(
            {
                start(c) {
                    desiredLog.push(c.desiredSize); // 10
                    c.enqueue('aa'); // size 2 -> desiredSize 8
                    desiredLog.push(c.desiredSize);
                },
                async pull(c) {
                    pullCount++;
                    if (pullCount === 1) {
                        c.enqueue('bbbb'); // size 4
                    } else if (pullCount === 2) {
                        c.enqueue('cccccc'); // size 6
                    } else {
                        c.close();
                    }
                },
            },
            { highWaterMark: 10, size(ch) { return ch.length; } }
        );

        const r1 = rs.getReader();
        const locked1 = rs.locked;
        const first = await r1.read();
        // Release lock mid-stream and hand off to a second reader.
        r1.releaseLock();
        const unlockedAfterRelease = !rs.locked;
        let releasedReadRejected = false;
        try { await r1.read(); } catch (e) { releasedReadRejected = e instanceof TypeError; }
        let r1ClosedRejected = false;
        try { await r1.closed; } catch (e) { r1ClosedRejected = e instanceof TypeError; }

        const r2 = new ReadableStreamDefaultReader(rs);
        const chunks = [first.value];
        while (true) {
            const { value, done } = await r2.read();
            if (done) break;
            chunks.push(value);
        }
        await r2.closed;

        // 2. Cancel unlocks check + return value is always undefined
        let cancelReason = null;
        const cancelable = new ReadableStream({
            cancel(reason) {
                cancelReason = reason;
                return 'ignored-value';
            }
        });
        const lockReader = cancelable.getReader();
        let lockedCancelRejected = false;
        try { await cancelable.cancel('nope'); }
        catch (e) { lockedCancelRejected = e instanceof TypeError; }
        lockReader.releaseLock();
        const cancelResult = await cancelable.cancel('stop-now');

        // 3. Enqueue/close on closed or errored stream throws TypeError
        let savedCtl = null;
        const errStream = new ReadableStream({ start(c) { savedCtl = c; } });
        savedCtl.error(new Error('manual-err'));
        const desiredAfterErr = savedCtl.desiredSize;
        let enqueueAfterErrThrows = false;
        try { savedCtl.enqueue('x'); } catch (e) { enqueueAfterErrThrows = e instanceof TypeError; }
        let errReadMsg = '';
        const er = errStream.getReader();
        try { await er.read(); } catch (e) { errReadMsg = e.message; }
        let errClosedMsg = '';
        try { await er.closed; } catch (e) { errClosedMsg = e.message; }

        return {
            desiredOk: desiredLog[0] === 10 && desiredLog[1] === 8,
            locked1,
            unlockedAfterRelease,
            releasedReadRejected,
            r1ClosedRejected,
            chunksOk: chunks.join(',') === 'aa,bbbb,cccccc',
            lockedCancelRejected,
            cancelReasonOk: cancelReason === 'stop-now',
            cancelResultUndef: cancelResult === undefined,
            desiredAfterErrNull: desiredAfterErr === null,
            enqueueAfterErrThrows,
            errReadMatches: errReadMsg === 'manual-err',
            errClosedMatches: errClosedMsg === 'manual-err',
        };
        "#,
    )
    .await;

    for (k, v) in out.as_object().unwrap() {
        assert_eq!(v, true, "default stream check {k} failed: {out}");
    }
}

#[tokio::test]
async fn byte_stream_byob_respond_new_view_auto_allocate_and_errors() {
    let mut page = page_with_html("<!doctype html><html><body></body></html>").await;
    let out = eval_async_json(
        &mut page,
        r#"
        // 1. BYOB reader with controller.byobRequest.view + respond(n) + close + respond(0)
        const payload = new Uint8Array([10, 20, 30, 40, 50, 60]);
        let offset = 0;
        const bs1 = new ReadableStream({
            type: 'bytes',
            pull(controller) {
                const req = controller.byobRequest;
                if (!req) return;
                if (offset >= payload.length) {
                    controller.close();
                    req.respond(0);
                    return;
                }
                const n = Math.min(req.view.byteLength, payload.length - offset);
                req.view.set(payload.subarray(offset, offset + n));
                offset += n;
                req.respond(n);
            }
        });
        const br1 = bs1.getReader({ mode: 'byob' });
        const a1 = await br1.read(new Uint8Array(4));
        const a2 = await br1.read(new Uint8Array(4));
        const a3 = await br1.read(new Uint8Array(4));
        await br1.closed;

        // 2. respondWithNewView + TypedArray kind preservation (Uint16Array)
        const bs2 = new ReadableStream({
            type: 'bytes',
            pull(c) {
                const req = c.byobRequest;
                const fresh = new Uint8Array([1, 0, 2, 0]);
                req.respondWithNewView(fresh);
                c.close();
            }
        });
        const br2 = new ReadableStreamBYOBReader(bs2);
        const u16Res = await br2.read(new Uint16Array(2));

        // 3. controller.enqueue(Uint8Array) buffering + partial BYOB reads
        const bs3 = new ReadableStream({
            type: 'bytes',
            start(c) {
                c.enqueue(new Uint8Array([1, 2, 3, 4, 5]));
                c.close();
            }
        });
        const br3 = bs3.getReader({ mode: 'byob' });
        const b1 = await br3.read(new Uint8Array(3));
        const b2 = await br3.read(new Uint8Array(3));
        const b3 = await br3.read(new Uint8Array(3));

        // 4. autoAllocateChunkSize with default reader
        let autoSent = false;
        let autoViewLen = 0;
        const bs4 = new ReadableStream({
            type: 'bytes',
            autoAllocateChunkSize: 8,
            pull(c) {
                const req = c.byobRequest;
                if (autoSent) {
                    c.close();
                    return;
                }
                autoSent = true;
                autoViewLen = req.view.byteLength;
                req.view[0] = 99;
                req.view[1] = 100;
                req.view[2] = 101;
                req.respond(3);
            }
        });
        const dr4 = bs4.getReader();
        const d1 = await dr4.read();
        const d2 = await dr4.read();

        // 5. Validation errors: non-byte BYOB rejected, 0-length view rejected, respond > len RangeError
        const nonByteRejectsByob = (() => {
            try { new ReadableStream().getReader({ mode: 'byob' }); return false; }
            catch (e) { return e instanceof TypeError; }
        })();
        const bsErr = new ReadableStream({ type: 'bytes' });
        const brErr = bsErr.getReader({ mode: 'byob' });
        let zeroViewRejected = false;
        try { await brErr.read(new Uint8Array(0)); }
        catch (e) { zeroViewRejected = e instanceof TypeError; }
        let nonViewRejected = false;
        try { await brErr.read('not-a-view'); }
        catch (e) { nonViewRejected = e instanceof TypeError; }

        let overRespondRangeErr = false;
        const bsOver = new ReadableStream({
            type: 'bytes',
            pull(c) {
                try { c.byobRequest.respond(99); }
                catch (e) { overRespondRangeErr = e instanceof RangeError; }
                c.close();
                c.byobRequest.respond(0);
            }
        });
        await bsOver.getReader({ mode: 'byob' }).read(new Uint8Array(4));

        // 6. Round 1 regression (#9): respondWithNewView alignment + close with unaligned trailing bytes
        let newViewUnalignedErr = false;
        const bsAlign = new ReadableStream({
            type: 'bytes',
            pull(c) {
                try { c.byobRequest.respondWithNewView(new Uint8Array([1, 2, 3])); }
                catch (e) { newViewUnalignedErr = e instanceof RangeError; }
                c.close();
                c.byobRequest.respond(0);
            }
        });
        await bsAlign.getReader({ mode: 'byob' }).read(new Uint16Array(2));

        let closeUnalignedThrew = false;
        let closeUnalignedCtl = null;
        const bsTrail1 = new ReadableStream({
            type: 'bytes',
            start(c) { closeUnalignedCtl = c; }
        });
        const brTrail1 = bsTrail1.getReader({ mode: 'byob' });
        const pendingRead1 = brTrail1.read(new Uint16Array(2));
        closeUnalignedCtl.enqueue(new Uint8Array([42]));
        try { closeUnalignedCtl.close(); }
        catch (e) { closeUnalignedThrew = e instanceof TypeError; }
        let pendingRead1Rejected = false;
        try { await pendingRead1; }
        catch (e) { pendingRead1Rejected = e instanceof TypeError; }

        const bsTrail2 = new ReadableStream({
            type: 'bytes',
            start(c) { c.enqueue(new Uint8Array([7])); c.close(); }
        });
        let lateUnalignedRejected = false;
        try { await bsTrail2.getReader({ mode: 'byob' }).read(new Uint16Array(2)); }
        catch (e) { lateUnalignedRejected = e instanceof TypeError; }

        return {
            byobChunk1: !a1.done && a1.value instanceof Uint8Array && Array.from(a1.value).join(',') === '10,20,30,40',
            byobChunk2: !a2.done && a2.value instanceof Uint8Array && Array.from(a2.value).join(',') === '50,60',
            byobDone: a3.done === true && a3.value instanceof Uint8Array && a3.value.byteLength === 0,
            u16Preserved: !u16Res.done && u16Res.value instanceof Uint16Array && u16Res.value.length === 2
                && u16Res.value[0] === 1 && u16Res.value[1] === 2,
            enqSlice1: !b1.done && Array.from(b1.value).join(',') === '1,2,3',
            enqSlice2: !b2.done && Array.from(b2.value).join(',') === '4,5',
            enqDone: b3.done === true && b3.value.byteLength === 0,
            autoAllocOk: autoViewLen === 8 && !d1.done && d1.value instanceof Uint8Array
                && Array.from(d1.value).join(',') === '99,100,101' && d2.done === true,
            nonByteRejectsByob,
            zeroViewRejected,
            nonViewRejected,
            overRespondRangeErr,
            newViewUnalignedErr,
            closeUnalignedThrew,
            pendingRead1Rejected,
            lateUnalignedRejected,
        };
        "#,
    )
    .await;

    for (k, v) in out.as_object().unwrap() {
        assert_eq!(v, true, "byte stream check {k} failed: {out}");
    }
}
