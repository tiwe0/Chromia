//! Offline W3C File API (`Blob`, `File`, `FileReader`) regression tests.

use super::eval_async_json;

#[tokio::test]
async fn wave1_blob_file_filereader_spec_behavior() {
    let res = eval_async_json(
        r#"
        // 1. Blob flattening: string, ArrayBuffer, subarray Uint8Array, DataView,
        //    nested Blob/File, and Set iterable.
        const ab = new ArrayBuffer(6);
        new Uint8Array(ab).set([65, 66, 67, 68, 69, 70]); // ABCDEF
        const sub = new Uint8Array(ab, 1, 3); // BCD
        const dv = new DataView(ab, 4, 2); // EF
        const inner = new Blob(['!']);
        const innerFile = new File(['?'], 'q.txt', { type: 'TEXT/PLAIN' });
        const b = new Blob(new Set(['A', sub, dv, inner, innerFile]), {
            type: 'Text/Plain; Charset=UTF-8',
        });
        const bText = await b.text();
        const bBytes = Array.from(await b.bytes());
        const bAbLen = (await b.arrayBuffer()).byteLength;

        // 2. MIME normalization & endings
        const badType = new Blob(['x'], { type: 'text/plain\u0100' }).type;
        const ctrlType = new Blob(['x'], { type: 'text/\x1fplain' }).type;
        const transparent = await new Blob(['a\r\nb\rc'], { endings: 'transparent' }).text();
        const nativeEndings = await new Blob(['a\r\nb\rc'], { endings: 'native' }).text();
        let badEndingsThrew = false;
        try { new Blob(['x'], { endings: 'bogus' }); } catch (e) { badEndingsThrew = e instanceof TypeError; }
        let nonSeqThrew = false;
        try { new Blob('not-a-seq'); } catch (e) { nonSeqThrew = e instanceof TypeError; }

        // 3. Blob.slice negative bounds, inverted range, File->Blob downgrade, BOM strip
        const sl1 = await b.slice(-4, -1, 'Application/JSON').text();
        const sl1Type = b.slice(-4, -1, 'Application/JSON').type;
        const slEmpty = b.slice(5, 2).size;
        const fileSlice = innerFile.slice(0, 1);
        const fileSliceIsOnlyBlob = (fileSlice instanceof Blob) && !(fileSlice instanceof File);
        const bomText = await new Blob([new Uint8Array([0xEF, 0xBB, 0xBF, 104, 105])]).text();

        // 4. Blob.stream() on non-empty and empty blobs
        const reader = b.stream().getReader();
        const chunks = [];
        while (true) {
            const { done, value } = await reader.read();
            if (done) break;
            chunks.push(...value);
        }
        const emptyRead = await new Blob([]).stream().getReader().read();

        // 5. File constructor & metadata
        let fileFewArgs = false;
        try { new File(['a']); } catch (e) { fileFewArgs = e instanceof TypeError; }
        const f = new File(['hi'], 'doc.txt', { type: 'Text/CSV', lastModified: 1700000000000 });
        const fMeta = {
            isBlob: f instanceof Blob,
            isFile: f instanceof File,
            name: f.name,
            type: f.type,
            size: f.size,
            lm: f.lastModified,
            lmDateOk: f.lastModifiedDate instanceof Date && f.lastModifiedDate.getTime() === 1700000000000,
            rel: f.webkitRelativePath,
        };

        // 6. FileReader constants, W3C §6.4 LOADING -> DONE lifecycle, InvalidStateError,
        //    windows-1252 decoding, readAs* modes, abort() guards, and invalid arg.
        const frConsts = [
            FileReader.EMPTY, FileReader.LOADING, FileReader.DONE,
            FileReader.prototype.EMPTY, FileReader.prototype.LOADING, FileReader.prototype.DONE,
        ];
        const frConstDesc = Object.getOwnPropertyDescriptor(FileReader, 'DONE');
        const readDone = (setup) => new Promise((resolve) => {
            const r = new FileReader();
            r.onloadend = () => resolve(r.result);
            setup(r);
        });
        const fr = new FileReader();
        const evLog = [];
        let syncState = -1;
        let syncResult = 'unset';
        let busyThrew = null;
        await new Promise((resolve) => {
            fr.addEventListener('loadstart', () => evLog.push('add:loadstart:' + fr.readyState + ':' + (fr.result === null)));
            fr.onloadstart = () => evLog.push('on:loadstart:' + fr.readyState);
            fr.onload = () => evLog.push('on:load:' + fr.readyState + ':' + fr.result);
            fr.addEventListener('load', () => evLog.push('add:load:' + fr.readyState));
            fr.onloadend = () => { evLog.push('on:loadend:' + fr.readyState); resolve(); };
            fr.readAsText(new Blob([new Uint8Array([0xEF, 0xBB, 0xBF]), 'rust']), 'utf-8');
            syncState = fr.readyState;
            syncResult = fr.result;
            try { fr.readAsText(new Blob(['dup'])); }
            catch (e) { busyThrew = [e instanceof DOMException, e.name]; }
        });
        const dataUrl = await readDone((r) => r.readAsDataURL(new Blob(['Hi!'], { type: 'text/plain' })));
        const defaultDataUrl = await readDone((r) => r.readAsDataURL(new Blob([new Uint8Array([0xFF, 0x00, 0x42])])));
        const abRes = await readDone((r) => r.readAsArrayBuffer(new Blob([new Uint8Array([1, 2, 3, 4])])));
        const binStr = await readDone((r) => r.readAsBinaryString(new Blob([new Uint8Array([65, 66, 67])])));
        const utf16Str = await readDone((r) => r.readAsText(new Blob([new Uint8Array([0xFF, 0xFE, 0x41, 0x00, 0x42, 0x00])]), 'utf-16le'));
        const win1252Str = await readDone((r) => r.readAsText(new Blob([new Uint8Array([0x80, 0x93, 0xE9])]), 'windows-1252'));

        // abort() on EMPTY and DONE must not fire events or alter readyState
        const frEmptyAbort = new FileReader();
        const emptyAbortLog = [];
        frEmptyAbort.onabort = () => emptyAbortLog.push('abort');
        frEmptyAbort.onloadend = () => emptyAbortLog.push('loadend');
        frEmptyAbort.abort();
        const doneAbortLog = [];
        fr.onabort = () => doneAbortLog.push('abort');
        fr.onloadend = () => doneAbortLog.push('loadend');
        fr.abort();
        const doneAbortState = fr.readyState;
        const doneAbortResult = fr.result;

        // abort() while LOADING fires abort -> loadend synchronously and cancels load
        const frAbort = new FileReader();
        const abortLog = [];
        frAbort.onabort = () => abortLog.push('abort:' + frAbort.readyState);
        frAbort.onload = () => abortLog.push('load');
        frAbort.onloadend = () => abortLog.push('loadend:' + frAbort.readyState);
        frAbort.readAsText(new Blob(['abc']));
        frAbort.abort();
        abortLog.push('after:' + frAbort.readyState);
        await Promise.resolve();
        let frBadArg = false;
        try { new FileReader().readAsText('not-a-blob'); } catch (e) { frBadArg = e instanceof TypeError; }

        // 7. Native Blob <-> URL.createObjectURL <-> fetch round-trip
        const blobUrl = URL.createObjectURL(new Blob(['oxide-native'], { type: 'text/plain' }));
        const fetched = await fetch(blobUrl);
        const fetchedText = await fetched.text();
        const fetchedCt = fetched.headers.get('content-type');
        URL.revokeObjectURL(blobUrl);

        return {
            bType: b.type, bSize: b.size, bText, bBytesLen: bBytes.length, bAbLen,
            badType, ctrlType, transparent, nativeEndings, badEndingsThrew, nonSeqThrew,
            sl1, sl1Type, slEmpty, fileSliceIsOnlyBlob, bomText,
            streamMatches: chunks.join(',') === bBytes.join(','),
            emptyStreamDone: emptyRead.done === true,
            fileFewArgs, fMeta,
            frConsts,
            frConstFrozen: frConstDesc.writable === false && frConstDesc.enumerable === true && frConstDesc.configurable === false,
            frIsET: fr instanceof EventTarget,
            evLog,
            syncState, syncResult, busyThrew,
            dataUrl,
            defaultDataUrl,
            abBytes: Array.from(new Uint8Array(abRes)),
            binStr,
            utf16Str,
            win1252Str,
            emptyAbortState: frEmptyAbort.readyState,
            emptyAbortLog,
            doneAbortState, doneAbortResult, doneAbortLog,
            abortLog,
            frBadArg,
            fetchedText,
            fetchedCt,
        };
        "#,
    )
    .await;

    assert_eq!(res["bType"], "text/plain; charset=utf-8");
    assert_eq!(res["bSize"], 8);
    assert_eq!(res["bText"], "ABCDEF!?");
    assert_eq!(res["bBytesLen"], 8);
    assert_eq!(res["bAbLen"], 8);
    assert_eq!(res["badType"], "");
    assert_eq!(res["ctrlType"], "");
    assert_eq!(res["transparent"], "a\r\nb\rc");
    let expected_native = if cfg!(windows) {
        "a\r\nb\r\nc"
    } else {
        "a\nb\nc"
    };
    assert_eq!(res["nativeEndings"], expected_native);
    assert_eq!(res["badEndingsThrew"], true);
    assert_eq!(res["nonSeqThrew"], true);
    assert_eq!(res["sl1"], "EF!");
    assert_eq!(res["sl1Type"], "application/json");
    assert_eq!(res["slEmpty"], 0);
    assert_eq!(res["fileSliceIsOnlyBlob"], true);
    assert_eq!(res["bomText"], "hi");
    assert_eq!(res["streamMatches"], true);
    assert_eq!(res["emptyStreamDone"], true);
    assert_eq!(res["fileFewArgs"], true);
    assert_eq!(
        res["fMeta"],
        serde_json::json!({
            "isBlob": true, "isFile": true, "name": "doc.txt", "type": "text/csv",
            "size": 2, "lm": 1700000000000i64, "lmDateOk": true, "rel": ""
        })
    );
    assert_eq!(res["frConsts"], serde_json::json!([0, 1, 2, 0, 1, 2]));
    assert_eq!(res["frConstFrozen"], true);
    assert_eq!(res["frIsET"], true);
    assert_eq!(res["syncState"], 1);
    assert_eq!(res["syncResult"], serde_json::Value::Null);
    assert_eq!(
        res["busyThrew"],
        serde_json::json!([true, "InvalidStateError"])
    );
    assert_eq!(res["dataUrl"], "data:text/plain;base64,SGkh");
    assert_eq!(
        res["defaultDataUrl"],
        "data:application/octet-stream;base64,/wBC"
    );
    assert_eq!(res["abBytes"], serde_json::json!([1, 2, 3, 4]));
    assert_eq!(res["binStr"], "ABC");
    assert_eq!(res["utf16Str"], "AB");
    assert_eq!(res["win1252Str"], "€“é");
    assert_eq!(res["emptyAbortState"], 0);
    assert_eq!(res["emptyAbortLog"], serde_json::json!([]));
    assert_eq!(res["doneAbortState"], 2);
    assert_eq!(res["doneAbortResult"], serde_json::Value::Null);
    assert_eq!(res["doneAbortLog"], serde_json::json!([]));
    assert_eq!(
        res["abortLog"],
        serde_json::json!(["abort:2", "loadend:2", "after:2"])
    );
    assert_eq!(res["frBadArg"], true);
    assert_eq!(res["fetchedText"], "oxide-native");
    assert_eq!(res["fetchedCt"], "text/plain");
    let ev_log: Vec<String> = serde_json::from_value(res["evLog"].clone()).unwrap();
    assert!(
        ev_log.contains(&"add:loadstart:1:true".to_string()),
        "evLog={ev_log:?}"
    );
    assert!(
        ev_log.contains(&"on:loadstart:1".to_string()),
        "evLog={ev_log:?}"
    );
    assert!(
        ev_log.contains(&"on:load:2:rust".to_string()),
        "evLog={ev_log:?}"
    );
    assert!(
        ev_log.contains(&"add:load:2".to_string()),
        "evLog={ev_log:?}"
    );
    assert!(
        ev_log.contains(&"on:loadend:2".to_string()),
        "evLog={ev_log:?}"
    );
}
