//! Tests for `TransformStream`, `TransformStreamDefaultController`,
//! `CompressionStream`, and `DecompressionStream` (`gzip`, `deflate`,
//! `deflate-raw` via `flate2`), including corrupt & truncated error paths.

use crate::{eval_async_json, page_with_html};
use flate2::write::GzEncoder;
use flate2::Compression;
use std::io::Write;

#[tokio::test]
async fn transform_stream_callbacks_identity_terminate_and_errors() {
    let mut page = page_with_html("<!DOCTYPE html><html><body></body></html>").await;
    let v = eval_async_json(
        &mut page,
        r#"
        function errName(fn) {
            try { fn(); return 'OK'; } catch (e) { return e.name; }
        }
        async function rejectName(p) {
            try { await p; return 'OK'; } catch (e) { return e && e.name ? e.name : String(e); }
        }
        async function readAll(readable) {
            const r = readable.getReader();
            const out = [];
            while (true) {
                const { done, value } = await r.read();
                if (done) break;
                out.push(value);
            }
            return out;
        }

        // 1. Identity transform + [SameObject] readable/writable
        const idTs = new TransformStream();
        const sameObjs = idTs.readable === idTs.readable && idTs.writable === idTs.writable;
        const iw = idTs.writable.getWriter();
        iw.write('one');
        iw.write('two');
        iw.close();
        const idOut = await readAll(idTs.readable);

        // 2. start / async transform / flush + pipeThrough
        let startCalled = false;
        let ctrlIsTsc = false;
        const upper = new TransformStream({
            start(c) {
                startCalled = true;
                ctrlIsTsc = c instanceof TransformStreamDefaultController;
            },
            async transform(chunk, c) {
                await Promise.resolve();
                c.enqueue(chunk.toUpperCase());
            },
            flush(c) {
                c.enqueue('END');
            },
        });
        const src = new ReadableStream({
            start(c) {
                c.enqueue('ab');
                c.enqueue('cd');
                c.close();
            },
        });
        const pipedOut = await readAll(src.pipeThrough(upper));

        // 3. controller.terminate() closes readable and errors writable
        const termTs = new TransformStream({
            transform(chunk, c) {
                if (chunk === 'STOP') {
                    c.terminate();
                } else {
                    c.enqueue(chunk);
                }
            },
        });
        const tw = termTs.writable.getWriter();
        await tw.write('keep');
        await tw.write('STOP');
        const termWriteErr = await rejectName(tw.write('after'));
        const termOut = await readAll(termTs.readable);

        // 4. transform throw errors both readable and writable
        const errTs = new TransformStream({
            transform() { throw new RangeError('bad-chunk'); },
        });
        const ew = errTs.writable.getWriter();
        const er = errTs.readable.getReader();
        const errWriteName = await rejectName(ew.write('boom'));
        const errReadName = await rejectName(er.read());

        // 5. readable.cancel(reason) invokes transformer.cancel(reason) & errors writable
        let cancelReason = null;
        const canTs = new TransformStream({
            cancel(reason) { cancelReason = reason; },
        });
        await canTs.readable.cancel('abort-it');
        const cw = canTs.writable.getWriter();
        const canWriteErr = await rejectName(cw.write('x'));

        // 6. Invalid readableType / writableType -> RangeError
        const badRt = errName(() => new TransformStream({ readableType: 'bytes' }));
        const badWt = errName(() => new TransformStream({ writableType: 'bytes' }));

        return {
            sameObjs,
            idOut,
            startCalled,
            ctrlIsTsc,
            pipedOut,
            termWriteErr,
            termOut,
            errWriteName,
            errReadName,
            cancelReason,
            canWriteErr,
            badRt,
            badWt,
        };
        "#,
    )
    .await;

    assert_eq!(v["sameObjs"], true);
    assert_eq!(v["idOut"], serde_json::json!(["one", "two"]));
    assert_eq!(v["startCalled"], true);
    assert_eq!(v["ctrlIsTsc"], true);
    assert_eq!(v["pipedOut"], serde_json::json!(["AB", "CD", "END"]));
    assert_eq!(v["termWriteErr"], "TypeError");
    assert_eq!(v["termOut"], serde_json::json!(["keep"]));
    assert_eq!(v["errWriteName"], "RangeError");
    assert_eq!(v["errReadName"], "RangeError");
    assert_eq!(v["cancelReason"], "abort-it");
    assert_eq!(v["canWriteErr"], "abort-it");
    assert_eq!(v["badRt"], "RangeError");
    assert_eq!(v["badWt"], "RangeError");
}

#[tokio::test]
async fn compression_and_decompression_streams_all_formats_and_errors() {
    let mut page = page_with_html("<!DOCTYPE html><html><body></body></html>").await;
    let v = eval_async_json(
        &mut page,
        r#"
        function errName(fn) {
            try { fn(); return 'OK'; } catch (e) { return e.name; }
        }
        async function rejectName(p) {
            try { await p; return 'OK'; } catch (e) { return e && e.name ? e.name : String(e); }
        }
        async function collectBytes(readable) {
            const r = readable.getReader();
            const chunks = [];
            let total = 0;
            while (true) {
                const { done, value } = await r.read();
                if (done) break;
                chunks.push(value);
                total += value.byteLength;
            }
            const out = new Uint8Array(total);
            let off = 0;
            for (const c of chunks) {
                out.set(c, off);
                off += c.byteLength;
            }
            return out;
        }

        const enc = new TextEncoder();
        const dec = new TextDecoder();
        const payloadText = 'BrowserOxide native CompressionStream 日本語 🚀! '.repeat(200);
        const payloadBytes = enc.encode(payloadText);

        // 1. Round-trip all 3 formats (multi-chunk pipeThrough + compression ratio check)
        const roundTrips = {};
        for (const fmt of ['gzip', 'deflate', 'deflate-raw']) {
            const c1 = payloadBytes.slice(0, 1500);
            const c2 = payloadBytes.slice(1500, 4500);
            const c3 = payloadBytes.slice(4500);

            const src = new ReadableStream({
                start(ctrl) {
                    ctrl.enqueue(c1);
                    ctrl.enqueue(c2);
                    ctrl.enqueue(c3);
                    ctrl.close();
                },
            });
            const compressed = await collectBytes(src.pipeThrough(new CompressionStream(fmt)));

            const src2 = new ReadableStream({
                start(ctrl) {
                    const mid = Math.floor(compressed.length / 2);
                    ctrl.enqueue(compressed.slice(0, mid));
                    ctrl.enqueue(compressed.slice(mid));
                    ctrl.close();
                },
            });
            const decompressed = await collectBytes(src2.pipeThrough(new DecompressionStream(fmt)));

            // Empty payload round-trip
            const emptySrc = new ReadableStream({ start(c) { c.close(); } });
            const emptyOut = await collectBytes(
                emptySrc.pipeThrough(new CompressionStream(fmt)).pipeThrough(new DecompressionStream(fmt))
            );

            // Truncated stream must reject on close
            const truncDs = new DecompressionStream(fmt);
            const tw = truncDs.writable.getWriter();
            const tr = truncDs.readable.getReader();
            const truncWriteP = tw.write(compressed.slice(0, Math.max(2, Math.floor(compressed.length / 2))));
            const truncCloseP = tw.close();
            const truncReadP = (async () => {
                while (true) {
                    const { done } = await tr.read();
                    if (done) break;
                }
            })();
            await truncWriteP.catch(() => {});
            const truncCloseErr = await rejectName(truncCloseP);
            const truncReadErr = await rejectName(truncReadP);

            // Trailing junk after valid compressed stream must reject with TypeError
            const junkBuf = new Uint8Array(compressed.length + 4);
            junkBuf.set(compressed, 0);
            junkBuf.set([0xde, 0xad, 0xbe, 0xef], compressed.length);
            const junkDs = new DecompressionStream(fmt);
            const jw = junkDs.writable.getWriter();
            const jr = junkDs.readable.getReader();
            const junkWriteErr = await rejectName(jw.write(junkBuf));
            const junkReadErr = await rejectName(jr.read());

            roundTrips[fmt] = {
                textMatch: dec.decode(decompressed) === payloadText,
                shrank: compressed.length < payloadBytes.length && compressed.length > 0,
                emptyLen: emptyOut.length,
                truncCloseErr,
                truncReadErr,
                junkWriteErr,
                junkReadErr,
            };
        }

        // 2. Corrupt garbage bytes into gzip & deflate reject with TypeError
        const corruptResults = {};
        for (const fmt of ['gzip', 'deflate']) {
            const ds = new DecompressionStream(fmt);
            const w = ds.writable.getWriter();
            const r = ds.readable.getReader();
            const bad = new Uint8Array([0xff, 0xfe, 0x00, 0x01, 0x02, 0x03]);
            const wErr = await rejectName(w.write(bad));
            const rErr = await rejectName(r.read());
            corruptResults[fmt] = { wErr, rErr };
        }

        // 3. Invalid format & non-BufferSource chunk & 0-byte DecompressionStream close
        const badFmtC = errName(() => new CompressionStream('brotli'));
        const badFmtD = errName(() => new DecompressionStream('lz4'));
        const nonBufCs = new CompressionStream('gzip');
        const nonBufW = nonBufCs.writable.getWriter();
        const nonBufErr = await rejectName(nonBufW.write('not-a-buffer-source'));
        const emptyDs = new DecompressionStream('gzip');
        const emptyDsErr = await rejectName(emptyDs.writable.getWriter().close());

        return {
            roundTrips,
            corruptResults,
            badFmtC,
            badFmtD,
            nonBufErr,
            emptyDsErr,
        };
        "#,
    )
    .await;

    for fmt in ["gzip", "deflate", "deflate-raw"] {
        assert_eq!(
            v["roundTrips"][fmt],
            serde_json::json!({
                "textMatch": true,
                "shrank": true,
                "emptyLen": 0,
                "truncCloseErr": "TypeError",
                "truncReadErr": "TypeError",
                "junkWriteErr": "TypeError",
                "junkReadErr": "TypeError",
            }),
            "round-trip failed for format {fmt}: {}",
            v["roundTrips"][fmt]
        );
    }
    for fmt in ["gzip", "deflate"] {
        assert_eq!(
            v["corruptResults"][fmt],
            serde_json::json!({ "wErr": "TypeError", "rErr": "TypeError" }),
            "corrupt test failed for {fmt}"
        );
    }
    assert_eq!(v["badFmtC"], "TypeError");
    assert_eq!(v["badFmtD"], "TypeError");
    assert_eq!(v["nonBufErr"], "TypeError");
    assert_eq!(v["emptyDsErr"], "TypeError");
}

#[tokio::test]
async fn transform_async_start_gating_and_decompression_bomb_limit() {
    // 1. Build a 130 MiB all-zero gzip bomb (~130 KiB compressed).
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    let zeros = vec![0u8; 1024 * 1024];
    for _ in 0..130 {
        enc.write_all(&zeros).expect("write zeros to gzip bomb");
    }
    let bomb_gz = enc.finish().expect("finish gzip bomb");
    assert!(
        bomb_gz.len() < 256 * 1024,
        "expected compact gzip bomb, got {} bytes",
        bomb_gz.len()
    );
    let mut bomb_hex = String::with_capacity(bomb_gz.len() * 2);
    for b in &bomb_gz {
        use std::fmt::Write as _;
        let _ = write!(&mut bomb_hex, "{b:02x}");
    }

    let mut page = page_with_html("<!DOCTYPE html><html><body></body></html>").await;
    let script = format!(
        r#"
        async function settle(p) {{
            try {{ await p; return {{ ok: true }}; }}
            catch (e) {{ return {{ ok: false, name: e && e.name ? e.name : String(e), msg: e && e.message ? e.message : String(e) }}; }}
        }}

        // A. Async transformer.start() gates writable writes until start() resolves
        let resolveStart = null;
        const events = [];
        let transformCalls = 0;
        const ts1 = new TransformStream({{
            start() {{
                return new Promise((res) => {{
                    resolveStart = () => {{ events.push('start-done'); res(); }};
                }});
            }},
            transform(chunk, ctrl) {{
                transformCalls++;
                events.push('transform:' + chunk);
                ctrl.enqueue(chunk.toUpperCase());
            }},
        }});
        const w1 = ts1.writable.getWriter();
        const r1 = ts1.readable.getReader();
        const wp1 = w1.write('hello');
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
        const callsBeforeStartResolves = transformCalls;
        resolveStart();
        await wp1;
        await w1.close();
        const read1 = await r1.read();
        const read1Done = await r1.read();

        // B. Async transformer.start() rejecting errors both sides and NEVER calls transform()
        let rejectStart = null;
        let transformCalls2 = 0;
        const ts2 = new TransformStream({{
            start() {{
                return new Promise((_res, rej) => {{ rejectStart = rej; }});
            }},
            transform() {{
                transformCalls2++;
            }},
        }});
        const w2 = ts2.writable.getWriter();
        const r2 = ts2.readable.getReader();
        const wp2 = w2.write('never');
        await Promise.resolve();
        rejectStart(new RangeError('start-boom'));
        const wp2Res = await settle(wp2);
        const r2Res = await settle(r2.read());

        // C. DecompressionStream rejects >128 MiB gzip bomb cleanly with TypeError
        const hex = "{bomb_hex}";
        const bomb = new Uint8Array(hex.length / 2);
        for (let i = 0; i < bomb.length; i++) {{
            bomb[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
        }}
        const ds = new DecompressionStream('gzip');
        const dw = ds.writable.getWriter();
        const dr = ds.readable.getReader();
        const bombWriteRes = await settle(dw.write(bomb));
        const bombReadRes = await settle(dr.read());

        return {{
            callsBeforeStartResolves,
            events,
            read1Val: read1.value,
            read1Done: read1Done.done,
            transformCalls2,
            wp2Res,
            r2Res,
            bombWriteRes,
            bombReadRes,
        }};
        "#
    );

    let v = eval_async_json(&mut page, &script).await;
    assert_eq!(v["callsBeforeStartResolves"], 0);
    assert_eq!(
        v["events"],
        serde_json::json!(["start-done", "transform:hello"])
    );
    assert_eq!(v["read1Val"], "HELLO");
    assert_eq!(v["read1Done"], true);
    assert_eq!(v["transformCalls2"], 0);
    assert_eq!(v["wp2Res"]["ok"], false);
    assert_eq!(v["wp2Res"]["name"], "RangeError");
    assert_eq!(v["wp2Res"]["msg"], "start-boom");
    assert_eq!(v["r2Res"]["ok"], false);
    assert_eq!(v["r2Res"]["name"], "RangeError");
    assert_eq!(v["r2Res"]["msg"], "start-boom");
    assert_eq!(v["bombWriteRes"]["ok"], false);
    assert_eq!(v["bombWriteRes"]["name"], "TypeError");
    assert!(
        v["bombWriteRes"]["msg"]
            .as_str()
            .unwrap_or("")
            .contains("safety limit"),
        "expected safety limit error, got: {}",
        v["bombWriteRes"]
    );
    assert_eq!(v["bombReadRes"]["ok"], false);
    assert_eq!(v["bombReadRes"]["name"], "TypeError");
}
