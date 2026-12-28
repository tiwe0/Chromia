//! Integration tests for native V8 WHATWG `URL`, `URLSearchParams`,
//! `TextEncoder`, and `TextDecoder` (`js_runtime::webidl::{url, url_search_params, encoding}`).

use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::webidl::{self, store::WebIdlStore};
use browser_oxide::stealth::StealthProfile;
use browser_oxide::Page;
use deno_core::{v8, JsRuntime, RuntimeOptions};

async fn eval(js: &str) -> String {
    let mut page = Page::from_html("<html><body></body></html>", None::<StealthProfile>)
        .await
        .expect("page builds");
    page.evaluate(js).expect("script evaluates")
}

async fn eval_secure(js: &str) -> String {
    let mut page = Page::with_profile(
        "<html><body></body></html>",
        "https://example.com/dir/page.html",
        browser_oxide::stealth::presets::chrome_148_macos(),
    )
    .await
    .expect("secure page builds");
    page.evaluate(js).expect("script evaluates")
}

// ============================================================================
// URL — WHATWG parsing, setters, opaque origins, static helpers
// ============================================================================

#[tokio::test]
async fn url_parsing_components_and_opaque_origins() {
    let out = eval(
        r#"JSON.stringify((() => {
            const u = new URL('https://user:pass@example.com:8443/a/b?k=1&m=2#sec');
            const rel = new URL('../c?x=9', 'https://example.com/dir/sub/file.html');
            const blobHttp = new URL('blob:https://example.com:8443/550e8400-e29b-41d4-a716-446655440000');
            const blobNull = new URL('blob:null/abc-123');
            const dataUrl = new URL('  DATA:text/plain;base64,SGk= ', 'https://example.com/');
            const aboutUrl = new URL('about:blank');
            const jsUrl = new URL('javascript:void(0)');
            const mailtoUrl = new URL('mailto:test@example.com');
            const defPort = new URL('https://example.com:443/p');
            const emptyQ = new URL('https://example.com/p?#');
            return {
                href: u.href,
                origin: u.origin,
                protocol: u.protocol,
                username: u.username,
                password: u.password,
                host: u.host,
                hostname: u.hostname,
                port: u.port,
                pathname: u.pathname,
                search: u.search,
                hash: u.hash,
                toStr: u.toString(),
                toJson: JSON.stringify(u),
                relHref: rel.href,
                blobHttpOrigin: blobHttp.origin,
                blobHttpProto: blobHttp.protocol,
                blobNullOrigin: blobNull.origin,
                dataHref: dataUrl.href,
                dataOrigin: dataUrl.origin,
                aboutProto: aboutUrl.protocol,
                jsProto: jsUrl.protocol,
                mailtoProto: mailtoUrl.protocol,
                defPortHost: defPort.host,
                defPort: defPort.port,
                emptySearch: emptyQ.search,
                emptyHash: emptyQ.hash,
            };
        })())"#,
    )
    .await;

    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["href"],
        "https://user:pass@example.com:8443/a/b?k=1&m=2#sec"
    );
    assert_eq!(v["origin"], "https://example.com:8443");
    assert_eq!(v["protocol"], "https:");
    assert_eq!(v["username"], "user");
    assert_eq!(v["password"], "pass");
    assert_eq!(v["host"], "example.com:8443");
    assert_eq!(v["hostname"], "example.com");
    assert_eq!(v["port"], "8443");
    assert_eq!(v["pathname"], "/a/b");
    assert_eq!(v["search"], "?k=1&m=2");
    assert_eq!(v["hash"], "#sec");
    assert_eq!(v["toStr"], v["href"]);
    assert_eq!(
        v["toJson"],
        "\"https://user:pass@example.com:8443/a/b?k=1&m=2#sec\""
    );
    assert_eq!(v["relHref"], "https://example.com/dir/c?x=9");
    assert_eq!(v["blobHttpOrigin"], "https://example.com:8443");
    assert_eq!(v["blobHttpProto"], "blob:");
    assert_eq!(v["blobNullOrigin"], "null");
    assert_eq!(v["dataHref"], "data:text/plain;base64,SGk=");
    assert_eq!(v["dataOrigin"], "null");
    assert_eq!(v["aboutProto"], "about:");
    assert_eq!(v["jsProto"], "javascript:");
    assert_eq!(v["mailtoProto"], "mailto:");
    assert_eq!(v["defPortHost"], "example.com");
    assert_eq!(v["defPort"], "");
    assert_eq!(v["emptySearch"], "");
    assert_eq!(v["emptyHash"], "");
}

#[tokio::test]
async fn url_setters_and_error_cases() {
    let out = eval(
        r#"JSON.stringify((() => {
            const u = new URL('https://example.com:8080/old?a=1#h1');
            u.protocol = 'http:ignored';
            u.username = 'alice';
            u.password = 's3cr3t';
            u.host = 'api.example.org'; // preserves port 8080
            const afterHostNoPort = u.href;
            u.host = 'api.example.org:9090';
            u.hostname = 'bad:1234'; // ignored per WHATWG
            const afterBadHostname = u.host;
            u.port = '9191abc';
            const afterPortDigits = u.port;
            u.port = '';
            u.pathname = '/v2/items';
            u.search = 'foo=bar';
            u.hash = 'top';
            const finalHref = u.href;

            let invalidUrlThrew = false;
            try { new URL('not a valid url'); } catch (e) { invalidUrlThrew = e instanceof TypeError; }
            let invalidBaseThrew = false;
            try { new URL('/a', 'not-a-base'); } catch (e) { invalidBaseThrew = e instanceof TypeError; }
            let invalidHrefThrew = false;
            try { u.href = ':::bad'; } catch (e) { invalidHrefThrew = e instanceof TypeError; }
            let noNewThrew = false;
            try { URL('https://example.com/'); } catch (e) { noNewThrew = e instanceof TypeError; }

            return {
                afterHostNoPort,
                afterBadHostname,
                afterPortDigits,
                finalHref,
                invalidUrlThrew,
                invalidBaseThrew,
                invalidHrefThrew,
                noNewThrew,
                canParseOk: URL.canParse('/rel', 'https://example.com/a'),
                canParseBad: URL.canParse(':::bad'),
                parseOk: URL.parse('/rel', 'https://example.com/a')?.href,
                parseOkIsUrl: URL.parse('https://example.com/') instanceof URL,
                parseBad: URL.parse(':::bad'),
            };
        })())"#,
    )
    .await;

    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["afterHostNoPort"],
        "http://alice:s3cr3t@api.example.org:8080/old?a=1#h1"
    );
    assert_eq!(v["afterBadHostname"], "api.example.org:9090");
    assert_eq!(v["afterPortDigits"], "9191");
    assert_eq!(
        v["finalHref"],
        "http://alice:s3cr3t@api.example.org/v2/items?foo=bar#top"
    );
    assert_eq!(v["invalidUrlThrew"], true);
    assert_eq!(v["invalidBaseThrew"], true);
    assert_eq!(v["invalidHrefThrew"], true);
    assert_eq!(v["noNewThrew"], true);
    assert_eq!(v["canParseOk"], true);
    assert_eq!(v["canParseBad"], false);
    assert_eq!(v["parseOk"], "https://example.com/rel");
    assert_eq!(v["parseOkIsUrl"], true);
    assert!(v["parseBad"].is_null());
}

#[tokio::test]
async fn url_and_search_params_live_sync_and_same_object() {
    let out = eval(
        r#"JSON.stringify((() => {
            const u = new URL('https://example.com/search?a=1&b=hello+world');
            const sp1 = u.searchParams;
            const sp2 = u.searchParams;
            const sameObject = sp1 === sp2;
            const initialB = sp1.get('b');

            // Mutate searchParams -> URL updates immediately.
            sp1.append('c', '3');
            sp1.set('a', '10');
            const afterSpMut = { search: u.search, href: u.href };

            // Mutate URL.search -> searchParams updates immediately.
            u.search = '?x=foo&y=bar';
            const afterSearchMut = {
                a: sp1.get('a'),
                x: sp1.get('x'),
                y: sp1.get('y'),
                size: sp1.size,
            };

            // Mutate URL.href -> searchParams updates immediately.
            u.href = 'https://other.test/path?k=v1&k=v2';
            const afterHrefMut = sp1.getAll('k');

            // Delete all entries via searchParams -> clears '?' cleanly.
            sp1.delete('k');
            const afterClear = { search: u.search, href: u.href, size: sp1.size };

            return { sameObject, initialB, afterSpMut, afterSearchMut, afterHrefMut, afterClear };
        })())"#,
    )
    .await;

    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["sameObject"], true);
    assert_eq!(v["initialB"], "hello world");
    assert_eq!(v["afterSpMut"]["search"], "?a=10&b=hello+world&c=3");
    assert_eq!(
        v["afterSpMut"]["href"],
        "https://example.com/search?a=10&b=hello+world&c=3"
    );
    assert!(v["afterSearchMut"]["a"].is_null());
    assert_eq!(v["afterSearchMut"]["x"], "foo");
    assert_eq!(v["afterSearchMut"]["y"], "bar");
    assert_eq!(v["afterSearchMut"]["size"], 2);
    assert_eq!(v["afterHrefMut"], serde_json::json!(["v1", "v2"]));
    assert_eq!(v["afterClear"]["search"], "");
    assert_eq!(v["afterClear"]["href"], "https://other.test/path");
    assert_eq!(v["afterClear"]["size"], 0);
}

#[tokio::test]
async fn url_create_and_revoke_object_url_roundtrip() {
    let mut page = Page::from_html(
        r#"<html><body><div id="out"></div><script>
            (async () => {
                const blob = new Blob(['native-url-blob'], { type: 'text/plain' });
                const objUrl = URL.createObjectURL(blob);
                const resp = await fetch(objUrl);
                const text = await resp.text();
                const ct = resp.headers.get('content-type');
                URL.revokeObjectURL(objUrl);
                let revokedFailed = false;
                try { await fetch(objUrl); } catch (_) { revokedFailed = true; }
                let badArgThrew = false;
                try { URL.createObjectURL(123); } catch (e) { badArgThrew = e instanceof TypeError; }
                document.getElementById('out').textContent = JSON.stringify({
                    startsBlob: objUrl.startsWith('blob:'),
                    text,
                    ct,
                    revokedFailed,
                    badArgThrew,
                });
            })();
        </script></body></html>"#,
        None::<StealthProfile>,
    )
    .await
    .expect("page builds");

    let raw = page.text_of("#out").expect("#out populated");
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["startsBlob"], true);
    assert_eq!(v["text"], "native-url-blob");
    assert_eq!(v["ct"], "text/plain");
    assert_eq!(v["revokedFailed"], true);
    assert_eq!(v["badArgThrew"], true);
}

#[tokio::test]
async fn url_create_object_url_uses_secure_location_origin() {
    let out = eval_secure(
        r#"(() => {
            const u = URL.createObjectURL(new Blob(['ok']));
            URL.revokeObjectURL(u);
            return u;
        })()"#,
    )
    .await;
    assert!(
        out.starts_with("blob:https://example.com/"),
        "expected blob URL with page origin, got: {out}"
    );
}

// ============================================================================
// URLSearchParams — initializers, 2-arg delete/has, UTF-16 sort, iterators
// ============================================================================

#[tokio::test]
async fn url_search_params_initializers_and_two_arg_methods() {
    let out = eval(
        r#"JSON.stringify((() => {
            const fromStr = new URLSearchParams('?a+b=1%202&x=1&x=2&x=1&y=3');
            const fromSeq = new URLSearchParams([['k1', 'v1'], ['k1', 'v2']]);
            const fromRec = new URLSearchParams({ alpha: 1, beta: 'two' });
            const fromCopy = new URLSearchParams(fromSeq);
            fromCopy.append('k2', 'v3');

            const hasX1 = fromStr.has('x', '1');
            const hasX9 = fromStr.has('x', '9');
            const hasXAny = fromStr.has('x');
            fromStr.delete('x', '1');
            const afterDelX1 = fromStr.getAll('x');
            fromStr.delete('x');
            const afterDelXAll = fromStr.getAll('x');

            // UTF-16 code unit sort: U+1F600 (0xD83D 0xDE00) < U+FF00 (0xFF00) in UTF-16!
            const utf16 = new URLSearchParams([['\uFF00', 'hi'], ['\u{1F600}', 'emoji'], ['a', '1'], ['a', '2']]);
            utf16.sort();
            const sortedKeys = [...utf16.keys()];
            const sortedEntries = [...utf16];

            // forEach with thisArg and iterators
            const seen = [];
            fromRec.forEach(function (v, k, self) {
                seen.push(`${this.prefix}:${k}=${v}:${self === fromRec}`);
            }, { prefix: 'p' });

            let badSeqThrew = false;
            try { new URLSearchParams([['only-one']]); } catch (e) { badSeqThrew = e instanceof TypeError; }

            return {
                decodedKey: fromStr.get('a b'),
                seqOrigSize: fromSeq.size,
                copySize: fromCopy.size,
                hasX1,
                hasX9,
                hasXAny,
                afterDelX1,
                afterDelXAll,
                sortedKeys,
                sortedEntries,
                seen,
                iterAlias: URLSearchParams.prototype[Symbol.iterator] === URLSearchParams.prototype.entries,
                values: [...fromRec.values()],
                badSeqThrew,
            };
        })())"#,
    )
    .await;

    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["decodedKey"], "1 2");
    assert_eq!(v["seqOrigSize"], 2);
    assert_eq!(v["copySize"], 3);
    assert_eq!(v["hasX1"], true);
    assert_eq!(v["hasX9"], false);
    assert_eq!(v["hasXAny"], true);
    assert_eq!(v["afterDelX1"], serde_json::json!(["2"]));
    assert_eq!(v["afterDelXAll"], serde_json::json!([]));
    assert_eq!(
        v["sortedKeys"],
        serde_json::json!(["a", "a", "\u{1F600}", "\u{FF00}"])
    );
    assert_eq!(
        v["sortedEntries"],
        serde_json::json!([
            ["a", "1"],
            ["a", "2"],
            ["\u{1F600}", "emoji"],
            ["\u{FF00}", "hi"]
        ])
    );
    assert_eq!(
        v["seen"],
        serde_json::json!(["p:alpha=1:true", "p:beta=two:true"])
    );
    assert_eq!(v["iterAlias"], true);
    assert_eq!(v["values"], serde_json::json!(["1", "two"]));
    assert_eq!(v["badSeqThrew"], true);
}

// ============================================================================
// TextEncoder & TextDecoder — WHATWG Encoding Standard
// ============================================================================

#[tokio::test]
async fn text_encoder_surrogates_and_encode_into_boundaries() {
    let out = eval(
        r#"JSON.stringify((() => {
            const enc = new TextEncoder();
            const emojiBytes = Array.from(enc.encode('A😀B'));
            const loneSurrogate = Array.from(enc.encode('\uD800'));
            const empty = Array.from(enc.encode());

            // Truncation boundary: 4-byte emoji must NOT be split into 3 remaining bytes.
            const buf = new Uint8Array(4);
            const r1 = enc.encodeInto('A😀', buf); // 'A' = 1 byte, '😀' needs 4 -> stops after 'A'

            // Full fit of emoji into a subarray view with non-zero byteOffset.
            const raw = new Uint8Array(10);
            const sub = raw.subarray(2, 7); // 5 bytes available
            const r2 = enc.encodeInto('A😀Z', sub); // 'A' (1) + '😀' (4) = 5 bytes, read = 3 UTF-16 units

            // Lone surrogate in encodeInto -> 3 bytes EF BF BD, 1 UTF-16 unit read.
            const buf3 = new Uint8Array(3);
            const r3 = enc.encodeInto('\uD800x', buf3);

            // ES2024 resizable ArrayBuffer destination (V8 158+ BackingStore::deref returns &[]).
            const rab = new ArrayBuffer(4, { maxByteLength: 16 });
            const rabView = new Uint8Array(rab);
            const rRab = enc.encodeInto('OK!', rabView);

            return {
                encoding: enc.encoding,
                emojiBytes,
                loneSurrogate,
                empty,
                r1,
                buf: Array.from(buf),
                r2,
                raw: Array.from(raw),
                r3,
                buf3: Array.from(buf3),
                rRab,
                rabBytes: Array.from(rabView),
            };
        })())"#,
    )
    .await;

    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["encoding"], "utf-8");
    assert_eq!(
        v["emojiBytes"],
        serde_json::json!([65, 240, 159, 152, 128, 66])
    );
    assert_eq!(v["loneSurrogate"], serde_json::json!([239, 191, 189]));
    assert_eq!(v["empty"], serde_json::json!([]));
    assert_eq!(v["r1"], serde_json::json!({ "read": 1, "written": 1 }));
    assert_eq!(v["buf"], serde_json::json!([65, 0, 0, 0]));
    assert_eq!(v["r2"], serde_json::json!({ "read": 3, "written": 5 }));
    assert_eq!(
        v["raw"],
        serde_json::json!([0, 0, 65, 240, 159, 152, 128, 0, 0, 0])
    );
    assert_eq!(v["r3"], serde_json::json!({ "read": 1, "written": 3 }));
    assert_eq!(v["buf3"], serde_json::json!([239, 191, 189]));
    assert_eq!(v["rRab"], serde_json::json!({ "read": 3, "written": 3 }));
    assert_eq!(v["rabBytes"], serde_json::json!([79, 75, 33, 0]));
}

#[tokio::test]
async fn text_decoder_labels_fatal_bom_byte_offset_and_streaming() {
    let out = eval(
        r#"JSON.stringify((() => {
            const utf8 = new TextDecoder('  UTF-8 ');
            const bomStrip = utf8.decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x48, 0x69]));
            const bomKeep = new TextDecoder('utf-8', { ignoreBOM: true })
                .decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x48, 0x69]));
            const lossy = utf8.decode(new Uint8Array([0x41, 0xFF, 0x42]));

            let fatalThrew = false;
            const fatalDec = new TextDecoder('utf-8', { fatal: true });
            try { fatalDec.decode(new Uint8Array([0x41, 0xFF])); }
            catch (e) { fatalThrew = e instanceof TypeError; }

            let badLabelRangeErr = false;
            try { new TextDecoder('bogus-charset-999'); }
            catch (e) { badLabelRangeErr = e instanceof RangeError; }

            // Subarray with non-zero byteOffset + DataView + ArrayBuffer.
            const full = new Uint8Array([0x58, 0x58, 0x48, 0x65, 0x6C, 0x6C, 0x6F, 0x59]);
            const subDecoded = utf8.decode(full.subarray(2, 7));
            const dvDecoded = utf8.decode(new DataView(full.buffer, 2, 5));
            const abDecoded = utf8.decode(new Uint8Array([0x4F, 0x4B]).buffer);

            // ES2024 resizable ArrayBuffer (must clamp to active byteLength, not maxByteLength)
            // and detached ArrayBuffer after transfer().
            const rab = new ArrayBuffer(2, { maxByteLength: 16 });
            new Uint8Array(rab).set([0x4F, 0x4B]);
            const rabDecoded = utf8.decode(rab);
            rab.resize(4);
            new Uint8Array(rab).set([0x21, 0x21], 2);
            const rabGrown = utf8.decode(rab);
            const moved = rab.transfer();
            const detachedDecoded = utf8.decode(rab);
            const movedDecoded = utf8.decode(moved);

            // windows-1252 / latin1 (0x80 => Euro sign U+20AC, 0xE9 => é).
            const win1252 = new TextDecoder('latin1');
            const winText = win1252.decode(new Uint8Array([0x80, 0xE9]));

            // utf-16le and utf-16be with BOM stripping.
            const u16le = new TextDecoder('utf-16');
            const u16leText = u16le.decode(new Uint8Array([0xFF, 0xFE, 0x48, 0x00, 0x69, 0x00]));
            const u16be = new TextDecoder('utf-16be');
            const u16beText = u16be.decode(new Uint8Array([0xFE, 0xFF, 0x00, 0x48, 0x00, 0x69]));

            // Streaming decode splitting a 4-byte emoji across two chunks, plus
            // UTF-16LE splitting a surrogate pair 3 bytes + 1 byte in fatal mode.
            const sdec = new TextDecoder('utf-8');
            const s1 = sdec.decode(new Uint8Array([0xF0, 0x9F]), { stream: true });
            const s2 = sdec.decode(new Uint8Array([0x98, 0x80]));
            const u16s = new TextDecoder('utf-16le', { fatal: true });
            const u16Stream = u16s.decode(new Uint8Array([0x3D, 0xD8, 0x00]), { stream: true })
                + u16s.decode(new Uint8Array([0xDE]));

            return {
                utf8Enc: utf8.encoding,
                fatalProp: fatalDec.fatal,
                ignoreBomProp: utf8.ignoreBOM,
                bomStrip,
                bomKeepCode0: bomKeep.charCodeAt(0),
                bomKeepRest: bomKeep.slice(1),
                lossy,
                fatalThrew,
                badLabelRangeErr,
                subDecoded,
                dvDecoded,
                abDecoded,
                rabDecoded,
                rabGrown,
                detachedDecoded,
                movedDecoded,
                winEnc: win1252.encoding,
                winText,
                u16leEnc: u16le.encoding,
                u16leText,
                u16beEnc: u16be.encoding,
                u16beText,
                streamResult: s1 + s2,
                u16Stream,
            };
        })())"#,
    )
    .await;

    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["utf8Enc"], "utf-8");
    assert_eq!(v["fatalProp"], true);
    assert_eq!(v["ignoreBomProp"], false);
    assert_eq!(v["bomStrip"], "Hi");
    assert_eq!(v["bomKeepCode0"], 0xFEFF);
    assert_eq!(v["bomKeepRest"], "Hi");
    assert_eq!(v["lossy"], "A\u{FFFD}B");
    assert_eq!(v["fatalThrew"], true);
    assert_eq!(v["badLabelRangeErr"], true);
    assert_eq!(v["subDecoded"], "Hello");
    assert_eq!(v["dvDecoded"], "Hello");
    assert_eq!(v["abDecoded"], "OK");
    assert_eq!(v["rabDecoded"], "OK");
    assert_eq!(v["rabGrown"], "OK!!");
    assert_eq!(v["detachedDecoded"], "");
    assert_eq!(v["movedDecoded"], "OK!!");
    assert_eq!(v["winEnc"], "windows-1252");
    assert_eq!(v["winText"], "€é");
    assert_eq!(v["u16leEnc"], "utf-16le");
    assert_eq!(v["u16leText"], "Hi");
    assert_eq!(v["u16beEnc"], "utf-16be");
    assert_eq!(v["u16beText"], "Hi");
    assert_eq!(v["streamResult"], "😀");
    assert_eq!(v["u16Stream"], "😀");
}

// ============================================================================
// Native V8 authenticity: [native code], class extends, Symbol.toStringTag,
// Illegal invocation brand checks, non-enumerable globals
// ============================================================================

#[tokio::test]
async fn native_v8_surface_brand_checks_and_subclassing() {
    let out = eval(
        r#"JSON.stringify((() => {
            const fpToStr = Function.prototype.toString;
            const checkIllegal = (fn) => {
                try { fn(); return false; } catch (e) { return e instanceof TypeError; }
            };

            class MyURL extends URL {}
            class MyUSP extends URLSearchParams {}
            class MyEnc extends TextEncoder {}
            class MyDec extends TextDecoder {}

            const mu = new MyURL('https://example.com/?a=1');
            const msp = new MyUSP('k=v');
            const menc = new MyEnc();
            const mdec = new MyDec();

            // `class K extends Method {}` must throw with `[native code]` and zero JS source leak.
            let methodExtendsMsg = '';
            try { eval('class K extends URL.prototype.toString {}'); }
            catch (e) { methodExtendsMsg = String(e.message); }

            return {
                urlStr: fpToStr.call(URL),
                uspStr: fpToStr.call(URLSearchParams),
                encStr: fpToStr.call(TextEncoder),
                decStr: fpToStr.call(TextDecoder),
                urlCanParseStr: fpToStr.call(URL.canParse),
                uspAppendStr: fpToStr.call(URLSearchParams.prototype.append),
                encEncodeStr: fpToStr.call(TextEncoder.prototype.encode),
                decDecodeStr: fpToStr.call(TextDecoder.prototype.decode),
                tags: [
                    Object.prototype.toString.call(new URL('https://example.com/')),
                    Object.prototype.toString.call(new URLSearchParams()),
                    Object.prototype.toString.call(new TextEncoder()),
                    Object.prototype.toString.call(new TextDecoder()),
                ],
                illegalUrlHref: checkIllegal(() => Object.getOwnPropertyDescriptor(URL.prototype, 'href').get.call({})),
                illegalUspGet: checkIllegal(() => URLSearchParams.prototype.get.call({}, 'a')),
                illegalEncEncode: checkIllegal(() => TextEncoder.prototype.encode.call({}, 'hi')),
                illegalDecDecode: checkIllegal(() => TextDecoder.prototype.decode.call({}, new Uint8Array())),
                subclassOk: (mu instanceof URL) && (mu instanceof MyURL) && mu.hostname === 'example.com'
                    && (msp instanceof URLSearchParams) && msp.get('k') === 'v'
                    && (menc instanceof TextEncoder) && menc.encoding === 'utf-8'
                    && (mdec instanceof TextDecoder) && mdec.encoding === 'utf-8',
                nonEnumGlobals: ['URL', 'URLSearchParams', 'TextEncoder', 'TextDecoder']
                    .every(n => Object.getOwnPropertyDescriptor(globalThis, n).enumerable === false),
                methodExtendsNoSourceLeak: !methodExtendsMsg.includes('{ return') && !methodExtendsMsg.includes('=>'),
            };
        })())"#,
    )
    .await;

    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["urlStr"], "function URL() { [native code] }");
    assert_eq!(v["uspStr"], "function URLSearchParams() { [native code] }");
    assert_eq!(v["encStr"], "function TextEncoder() { [native code] }");
    assert_eq!(v["decStr"], "function TextDecoder() { [native code] }");
    assert_eq!(v["urlCanParseStr"], "function canParse() { [native code] }");
    assert_eq!(v["uspAppendStr"], "function append() { [native code] }");
    assert_eq!(v["encEncodeStr"], "function encode() { [native code] }");
    assert_eq!(v["decDecodeStr"], "function decode() { [native code] }");
    assert_eq!(
        v["tags"],
        serde_json::json!([
            "[object URL]",
            "[object URLSearchParams]",
            "[object TextEncoder]",
            "[object TextDecoder]"
        ])
    );
    assert_eq!(v["illegalUrlHref"], true);
    assert_eq!(v["illegalUspGet"], true);
    assert_eq!(v["illegalEncEncode"], true);
    assert_eq!(v["illegalDecDecode"], true);
    assert_eq!(v["subclassOk"], true);
    assert_eq!(v["nonEnumGlobals"], true);
    assert_eq!(v["methodExtendsNoSourceLeak"], true);
}

#[test]
fn child_realm_distinct_constructors_and_gc_reclamation() {
    let _tokio_guard = browser_oxide::js_runtime::runtime::ensure_tokio_context();
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::install_wave1(scope);
    }

    // Allocate 200 live-linked URL + URLSearchParams + TextEncoder + TextDecoder objects.
    let before_gc = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        let code = v8::String::new(
            scope,
            "(() => { for (let i = 0; i < 50; i++) { const u = new URL('https://e.test/?i=' + i); u.searchParams.set('x', '1'); new TextEncoder().encode('a'); new TextDecoder(); } })()",
        )
        .unwrap();
        let script = v8::Script::compile(scope, code, None).unwrap();
        script.run(scope).unwrap();
        WebIdlStore::live_count(scope)
    };
    assert!(
        before_gc >= 150,
        "expected >=150 live objects, got {before_gc}"
    );

    for _ in 0..4 {
        rt.v8_isolate().low_memory_notification();
    }
    let after_gc = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc < 20,
        "GC finalizers must reclaim dead URL/URLSearchParams/TextEncoder/TextDecoder (before={before_gc}, after={after_gc})"
    );

    // Child realm receives realm-distinct constructors + Symbol.iterator alias hook.
    let child_ok = {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = v8::Local::new(scope, &child_global_g);

        let distinct = ["URL", "URLSearchParams", "TextEncoder", "TextDecoder"]
            .iter()
            .all(|name| {
                let k = v8::String::new(scope, name).unwrap();
                let p = parent_global.get(scope, k.into()).unwrap();
                let c = child_global.get(scope, k.into()).unwrap();
                p != c && c.is_function()
            });

        let cs = &mut v8::ContextScope::new(scope, child_ctx);
        let src = v8::String::new(
            cs,
            "(() => { const u = new URL('https://c.test/?a=1'); u.searchParams.append('b', '2'); return URLSearchParams.prototype[Symbol.iterator] === URLSearchParams.prototype.entries && u.href === 'https://c.test/?a=1&b=2' && new TextDecoder().decode(new TextEncoder().encode('ok')) === 'ok'; })()",
        )
        .unwrap();
        let script = v8::Script::compile(cs, src, None).unwrap();
        distinct && script.run(cs).unwrap().boolean_value(cs)
    };
    assert!(
        child_ok,
        "child realm must have distinct native URL/Encoding constructors"
    );
}
