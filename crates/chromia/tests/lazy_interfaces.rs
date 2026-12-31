//! A page creates an interface such as `AudioContext` when a script first reads
//! it. These tests hold that against what a script would see if all of them had
//! been there from the start.

use chromia::Page;
use chromia::stealth::StealthProfile;

const FRAME: &str = "<!DOCTYPE html><html><body><iframe></iframe></body></html>";

async fn page() -> Page {
    Page::from_html(FRAME, None::<StealthProfile>)
        .await
        .unwrap()
}

/// Each line of `checks` is an expression that has to be `true`.
async fn holds(setup: &str, checks: &[&str]) {
    let mut page = page().await;
    page.evaluate(setup).unwrap();
    for check in checks {
        assert_eq!(page.evaluate(check).unwrap(), "true", "{check}");
    }
}

#[tokio::test]
async fn an_unread_interface_looks_like_any_other_property() {
    holds(
        "var before = JSON.stringify(Reflect.ownKeys(window).map(String));
         var unread = Object.getOwnPropertyDescriptor(window, 'AudioContext');",
        &[
            "typeof unread.value === 'function'",
            "unread.writable && unread.configurable && !unread.enumerable",
            "!('get' in unread)",
            "unread.value === AudioContext",
            // Reading them all must not move or drop a single one.
            "Reflect.ownKeys(window).forEach((key) => window[key]),
             before === JSON.stringify(Reflect.ownKeys(window).map(String))",
        ],
    )
    .await;
}

#[tokio::test]
async fn a_script_may_replace_an_interface_before_reading_it() {
    holds(
        "window.Blob = 'assigned';
         Object.defineProperty(window, 'Headers', { value: 'defined' });
         delete window.FormData;
         function Notification() {}",
        &[
            "Blob === 'assigned'",
            "Headers === 'defined'",
            "typeof FormData === 'undefined' && !('FormData' in window)",
            "new Notification() instanceof Notification",
        ],
    )
    .await;
}

#[tokio::test]
async fn interfaces_inherit_in_whichever_order_they_are_read() {
    holds(
        "var div = document.createElement('div');",
        &[
            // An instance exists before its constructor has been read.
            "Object.getPrototypeOf(div) === HTMLDivElement.prototype",
            "div.constructor === HTMLDivElement",
            // The child before its parents, natively implemented and not.
            "Object.getPrototypeOf(HTMLDivElement) === HTMLElement",
            "Object.getPrototypeOf(HTMLElement.prototype) === Element.prototype",
            "Object.getPrototypeOf(CSSSkewX) === CSSTransformComponent",
            "Object.getPrototypeOf(CSSSkewX.prototype) === CSSTransformComponent.prototype",
            // The parent before its child.
            "Event && Object.getPrototypeOf(MouseEvent) === UIEvent",
            "div instanceof EventTarget",
        ],
    )
    .await;
}

#[tokio::test]
async fn an_alias_is_the_same_object() {
    holds(
        "",
        &[
            "webkitURL === URL",
            "WebKitCSSMatrix === DOMMatrix",
            "webkitSpeechGrammar === SpeechGrammar",
            "WebKitMutationObserver === MutationObserver",
        ],
    )
    .await;
}

/// `frame.Event` runs in the realm of the reader and has to give the interface
/// of the frame.
#[tokio::test]
async fn every_frame_has_its_own_interfaces() {
    holds(
        "var frame = document.querySelector('iframe').contentWindow;",
        &[
            "frame.HTMLElement === frame.HTMLElement",
            "frame.HTMLElement !== HTMLElement",
            "Object.getPrototypeOf(frame.HTMLElement) === frame.Element",
            "Object.getPrototypeOf(frame.HTMLElement) !== Element",
            "frame.HTMLElement instanceof frame.Function",
            "frame.CSSSkewX !== CSSSkewX",
            "Object.getPrototypeOf(frame.CSSSkewX) === frame.CSSTransformComponent",
        ],
    )
    .await;
}

/// Lists the interfaces of the window in their order, each with its attributes
/// and its chain of constructors, which must end at `Function.prototype`.
const INTERFACES: &str = "
    Reflect.ownKeys(window).map((key) => {
        const own = Object.getOwnPropertyDescriptor(window, key);
        if (!/^[A-Zw]/.test(String(key)) || own.enumerable) return '';
        const chain = [];
        let c = own.value;
        for (; typeof c === 'function' && c !== Function.prototype; c = Object.getPrototypeOf(c)) {
            chain.push(c.name);
        }
        chain.push(c === Function.prototype ? '' : String(c));
        return [key, own.writable, own.configurable, chain.join('<')].join(' ');
    }).filter(Boolean).join('\\n')";

/// Constructors that are not in the registry of interfaces.
const NOT_RESTORED: [&str; 3] = ["Audio", "Image", "Option"];

/// Constructors of JavaScript itself. They are not restored, and the scripts of
/// the test need some of them.
const BUILTINS: &str = r"/^(Array|ArrayBuffer|AsyncDisposableStack|BigInt|Big(Int|Uint)64Array|Boolean|DataView|Date|DisposableStack|(Aggregate|Eval|Range|Reference|Suppressed|Syntax|Type|URI)?Error|FinalizationRegistry|Float(16|32|64)Array|Function|U?[Ii]nt(8|16|32)Array|Iterator|Map|Number|Object|Promise|Proxy|RegExp|Set|SharedArrayBuffer|String|Symbol|Uint8ClampedArray|Weak(Map|Ref|Set))$/";

/// Whatever one page does to the constructor of an interface, the next page in
/// the same isolate finds it as it was. Changes of its members stay.
#[tokio::test]
async fn a_reused_page_has_its_interfaces_back() {
    const HTML: &str = "<!DOCTYPE html><p>x</p>";
    let vandals = [
        "",
        "window[name];",
        "window[name] = undefined;",
        "window[name] = null;",
        "Object.defineProperty(window, name, { get() {}, configurable: true });",
        "Object.setPrototypeOf(window[name], null);",
    ];
    for address in ["https://a.test/", "http://a.test/"] {
        for vandal in vandals {
            let mut page = Page::from_html_with_url(HTML, address, None::<StealthProfile>)
                .await
                .unwrap();
            let before = page.evaluate(INTERFACES).unwrap();
            page.evaluate(&format!(
                "for (const name of Object.getOwnPropertyNames(window)) {{
                    const own = Object.getOwnPropertyDescriptor(window, name);
                    const isInterface = /^[A-Zw]/.test(name) && !own.enumerable
                        && typeof own.value === 'function' && own.value.prototype
                        && !{BUILTINS}.test(name);
                    if (isInterface) {{ {vandal} }}
                }}"
            ))
            .unwrap();
            page.reset_for_reuse();
            page.reload_html(HTML, address);
            let after = page.evaluate(INTERFACES).unwrap();

            let left_behind: Vec<_> = before
                .lines()
                .zip(after.lines())
                .filter(|(before, after)| before != after)
                .filter(|(before, _)| !NOT_RESTORED.contains(&before.split(' ').next().unwrap()))
                .collect();
            assert!(
                left_behind.is_empty(),
                "{address} {vandal}\n{left_behind:#?}"
            );
            assert_eq!(before.lines().count(), after.lines().count(), "{vandal}");
        }
    }
}

/// A deleted interface comes back too. Its place in the window is lost.
#[tokio::test]
async fn a_reused_page_has_deleted_interfaces_back() {
    let mut page = Page::from_html_with_url("", "https://a.test/", None::<StealthProfile>)
        .await
        .unwrap();
    page.evaluate(
        "for (const name of ['Event', 'GPUDevice', 'Navigation', 'NavigationDestination',
                             'PerformanceTiming', 'webkitURL', 'webkitMediaStream',
                             'webkitRTCPeerConnection', 'webkitSpeechGrammar']) delete window[name]",
    )
    .unwrap();
    page.reset_for_reuse();
    for check in [
        "new Event('x') instanceof Event",
        "GPUDevice.name === 'GPUDevice'",
        "navigation instanceof Navigation",
        "NavigationDestination.name === 'NavigationDestination'",
        "performance.timing instanceof PerformanceTiming",
        "webkitURL === URL",
        "webkitMediaStream === MediaStream",
        "webkitRTCPeerConnection === RTCPeerConnection",
        "webkitSpeechGrammar === SpeechGrammar",
    ] {
        assert_eq!(page.evaluate(check).unwrap(), "true", "{check}");
    }
}

/// The reason for all this. The live heap of an empty page is 1.3 MB, and was
/// 3.3 MB with every interface created up front.
#[tokio::test]
async fn an_empty_page_has_a_small_heap() {
    let mut page = Page::from_html("<!DOCTYPE html>", None::<StealthProfile>)
        .await
        .unwrap();
    page.collect_garbage();
    let heap = page.v8_heap_used_bytes();
    assert!(heap < 1_800_000, "{heap} bytes");
}
