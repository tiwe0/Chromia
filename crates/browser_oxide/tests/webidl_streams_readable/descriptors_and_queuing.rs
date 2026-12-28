//! Chrome 148 descriptors, `[native code]`, brand checks, queuing strategies,
//! and `ReadableStream` constructor validation tests.

use crate::{eval_async_json, page_with_html};

#[tokio::test]
async fn chrome_148_descriptors_and_brand_checks() {
    let mut page = page_with_html("<!doctype html><html><body></body></html>").await;
    let out = eval_async_json(
        &mut page,
        r#"
        const names = [
            ['ByteLengthQueuingStrategy', 1],
            ['CountQueuingStrategy', 1],
            ['ReadableStream', 0],
            ['ReadableStreamDefaultReader', 1],
            ['ReadableStreamBYOBReader', 1],
            ['ReadableStreamDefaultController', 0],
            ['ReadableByteStreamController', 0],
            ['ReadableStreamBYOBRequest', 0],
        ];
        const ctors = {};
        for (const [n, len] of names) {
            const C = globalThis[n];
            const gd = Object.getOwnPropertyDescriptor(globalThis, n);
            const pd = Object.getOwnPropertyDescriptor(C, 'prototype');
            ctors[n] = typeof C === 'function'
                && C.length === len
                && C.toString().includes('[native code]')
                && gd.writable === true && gd.enumerable === false && gd.configurable === true
                && pd.writable === false && pd.enumerable === false && pd.configurable === false
                && C.prototype[Symbol.toStringTag] === n;
        }

        const illegalCtors = {};
        for (const n of [
            'ReadableStreamDefaultController',
            'ReadableByteStreamController',
            'ReadableStreamBYOBRequest',
        ]) {
            try { new globalThis[n](); illegalCtors[n] = false; }
            catch (e) { illegalCtors[n] = e instanceof TypeError; }
        }

        const rsProto = ReadableStream.prototype;
        const asyncIterDesc = Object.getOwnPropertyDescriptor(rsProto, Symbol.asyncIterator);
        const rsChecks = {
            noFromStatic: !('from' in ReadableStream) && ReadableStream.from === undefined,
            asyncIterSameFn: rsProto[Symbol.asyncIterator] === rsProto.values,
            asyncIterAttrs: asyncIterDesc.writable === true
                && asyncIterDesc.enumerable === false
                && asyncIterDesc.configurable === true,
            lockedGetter: Object.getOwnPropertyDescriptor(rsProto, 'locked').get.name === 'get locked',
            arities: rsProto.cancel.length === 0
                && rsProto.getReader.length === 0
                && rsProto.pipeThrough.length === 1
                && rsProto.pipeTo.length === 1
                && rsProto.tee.length === 0
                && rsProto.values.length === 0,
            defaultReaderArities: ReadableStreamDefaultReader.prototype.cancel.length === 0
                && ReadableStreamDefaultReader.prototype.read.length === 0
                && ReadableStreamDefaultReader.prototype.releaseLock.length === 0,
            byobReaderArities: ReadableStreamBYOBReader.prototype.cancel.length === 0
                && ReadableStreamBYOBReader.prototype.read.length === 1
                && ReadableStreamBYOBReader.prototype.releaseLock.length === 0,
            defaultCtlArities: ReadableStreamDefaultController.prototype.close.length === 0
                && ReadableStreamDefaultController.prototype.enqueue.length === 0
                && ReadableStreamDefaultController.prototype.error.length === 0,
            byteCtlArities: ReadableByteStreamController.prototype.close.length === 0
                && ReadableByteStreamController.prototype.enqueue.length === 1
                && ReadableByteStreamController.prototype.error.length === 0,
            byobReqArities: ReadableStreamBYOBRequest.prototype.respond.length === 1
                && ReadableStreamBYOBRequest.prototype.respondWithNewView.length === 1,
        };

        const brandChecks = {};
        const checkBrand = (key, fn) => {
            try { fn(); brandChecks[key] = false; }
            catch (e) { brandChecks[key] = e instanceof TypeError; }
        };
        checkBrand('rs.locked', () => Object.getOwnPropertyDescriptor(rsProto, 'locked').get.call({}));
        checkBrand('rs.getReader', () => rsProto.getReader.call({}));
        checkBrand('rdr.read', () => ReadableStreamDefaultReader.prototype.read.call({}));
        checkBrand('byobRdr.read', () => ReadableStreamBYOBReader.prototype.read.call({}, new Uint8Array(1)));
        checkBrand('ctl.enqueue', () => ReadableStreamDefaultController.prototype.enqueue.call({}, 1));
        checkBrand('byteCtl.enqueue', () => ReadableByteStreamController.prototype.enqueue.call({}, new Uint8Array(1)));
        checkBrand('byobReq.respond', () => ReadableStreamBYOBRequest.prototype.respond.call({}, 1));
        checkBrand('blqs.hwm', () => Object.getOwnPropertyDescriptor(ByteLengthQueuingStrategy.prototype, 'highWaterMark').get.call({}));
        checkBrand('cqs.hwm', () => Object.getOwnPropertyDescriptor(CountQueuingStrategy.prototype, 'highWaterMark').get.call({}));

        return { ctors, illegalCtors, rsChecks, brandChecks };
        "#,
    )
    .await;

    for group in ["ctors", "illegalCtors", "rsChecks", "brandChecks"] {
        for (k, v) in out[group].as_object().unwrap() {
            assert_eq!(v, true, "{group}.{k} failed: {out}");
        }
    }
}

#[tokio::test]
async fn queuing_strategies_and_constructor_validation() {
    let mut page = page_with_html("<!doctype html><html><body></body></html>").await;
    let out = eval_async_json(
        &mut page,
        r#"
        const bq1 = new ByteLengthQueuingStrategy({ highWaterMark: 16 });
        const bq2 = new ByteLengthQueuingStrategy({ highWaterMark: 32 });
        const cq1 = new CountQueuingStrategy({ highWaterMark: 4 });
        const cq2 = new CountQueuingStrategy({ highWaterMark: 8 });

        const blqsSizeNullThrows = (() => {
            try { bq1.size(null); return false; } catch (e) { return e instanceof TypeError; }
        })();
        const blqsMissingArgThrows = (() => {
            try { new ByteLengthQueuingStrategy(); return false; } catch (e) { return e instanceof TypeError; }
        })();
        const cqsMissingHwmThrows = (() => {
            try { new CountQueuingStrategy({}); return false; } catch (e) { return e instanceof TypeError; }
        })();

        const byteSizeRejects = (() => {
            try { new ReadableStream({ type: 'bytes' }, { size() { return 1; } }); return false; }
            catch (e) { return e instanceof RangeError; }
        })();
        const badTypeRejects = (() => {
            try { new ReadableStream({ type: 'invalid' }); return false; }
            catch (e) { return e instanceof TypeError; }
        })();
        const autoZeroRejects = (() => {
            try { new ReadableStream({ type: 'bytes', autoAllocateChunkSize: 0 }); return false; }
            catch (e) { return e instanceof TypeError; }
        })();
        const negHwmRejects = (() => {
            try { new ReadableStream({}, { highWaterMark: -1 }); return false; }
            catch (e) { return e instanceof RangeError; }
        })();
        const syncStartThrows = (() => {
            try {
                new ReadableStream({ start() { throw new RangeError('boom-sync'); } });
                return false;
            } catch (e) {
                return e instanceof RangeError && e.message === 'boom-sync';
            }
        })();

        // Async start rejection errors stream cleanly.
        const asyncErrStream = new ReadableStream({
            start() { return Promise.reject(new Error('boom-async')); }
        });
        let asyncErrMsg = '';
        try {
            await asyncErrStream.getReader().read();
        } catch (e) {
            asyncErrMsg = e.message;
        }

        return {
            bqHwm: bq1.highWaterMark === 16 && bq2.highWaterMark === 32,
            bqSizeCached: bq1.size === bq2.size
                && bq1.size.name === 'size'
                && bq1.size.length === 1
                && bq1.size.toString().includes('[native code]'),
            bqSizeEval: bq1.size(new Uint8Array(10)) === 10
                && bq1.size({ byteLength: 7 }) === 7
                && bq1.size(42) === undefined,
            blqsSizeNullThrows,
            blqsMissingArgThrows,
            cqHwm: cq1.highWaterMark === 4 && cq2.highWaterMark === 8,
            cqSizeCached: cq1.size === cq2.size
                && cq1.size.name === 'size'
                && cq1.size.length === 0
                && cq1.size.toString().includes('[native code]'),
            cqSizeEval: cq1.size(null) === 1 && cq1.size('abc') === 1,
            cqsMissingHwmThrows,
            byteSizeRejects,
            badTypeRejects,
            autoZeroRejects,
            negHwmRejects,
            syncStartThrows,
            asyncErrMatches: asyncErrMsg === 'boom-async',
        };
        "#,
    )
    .await;

    for (k, v) in out.as_object().unwrap() {
        assert_eq!(v, true, "strategy/ctor check {k} failed: {out}");
    }
}
