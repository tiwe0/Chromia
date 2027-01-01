//! Wave 8 Slice A integration & unit tests:
//! - Chrome-148-exact `tag_dispatch` across HTML, SVG, MathML & custom elements
//! - All 57 Slice A native `HTML*Element` interfaces (inheritance, `[native code]`,
//!   `Illegal constructor`, `v8::Signature` brand checks, reflected attributes)
//! - Named constructors `Image(w, h)` & `Audio(src)` (`proto === HTML*Element.prototype`)
//! - Native `HTMLCanvasElement` (`getContext`, `toDataURL`, `transferControlToOffscreen`)
//! - `HTMLAnchorElement`/`HTMLAreaElement` URL decomposition, `HTMLMediaElement`
//!   (`canPlayType`, playback, `TimeRanges`), `HTMLVideoElement` (Gecko-gated rVFC),
//!   `HTMLScriptElement.supports`, `HTMLLinkElement`/`HTMLStyleElement.sheet`,
//!   `HTMLSlotElement`, `HTMLDialogElement`, and all 6 `HTMLTable*Element`s
//! - Child realm distinctness, Worker isolation, warm-reuse reset & cyclic GC.

use chromia::dom::Dom;
use chromia::dom::node::QualName;
use chromia::js_runtime::extensions::canvas_ext::{CanvasState, canvas_extension};
use chromia::js_runtime::extensions::console_ext::console_extension;
use chromia::js_runtime::extensions::crypto_ext::crypto_extension;
use chromia::js_runtime::extensions::dom_ext::dom_extension;
use chromia::js_runtime::extensions::fetch_ext::{FetchState, fetch_extension};
use chromia::js_runtime::extensions::layout_ext::layout_extension;
use chromia::js_runtime::extensions::nav_ext::{NavSignal, nav_extension};
use chromia::js_runtime::extensions::perf_ext::{PerfState, perf_extension};
use chromia::js_runtime::extensions::stealth_ext::{StealthState, stealth_extension};
use chromia::js_runtime::extensions::timer_ext::{TimerState, timer_extension};
use chromia::js_runtime::extensions::webgl_ext::{WebGLState, webgl_extension};
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::state::DomState;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::dom::tag_dispatch::{
    MATHML_NS, element_interface_id, html_tag_to_interface_id, is_potential_custom_element_name,
    svg_tag_to_interface_id,
};
use chromia::js_runtime::webidl::dom::{DomNodeState, DomWrapperCache};
use chromia::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use chromia::stealth::{StealthProfile, presets};
use deno_core::{JsRuntime, RuntimeOptions, v8};
use serde_json::Value;

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";

fn make_test_runtime(profile: Option<StealthProfile>, is_worker: bool) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![
            console_extension::init(),
            crypto_extension::init(),
            dom_extension::init(),
            timer_extension::init(),
            stealth_extension::init(),
            fetch_extension::init(),
            canvas_extension::init(),
            layout_extension::init(),
            webgl_extension::init(),
            perf_extension::init(),
            nav_extension::init(),
        ],
        ..Default::default()
    });
    let mut dom_state = DomState::new(Dom::new());
    dom_state = dom_state.with_base_url(url::Url::parse("https://example.test/dir/page").unwrap());
    rt.op_state().borrow_mut().put(dom_state);
    rt.op_state().borrow_mut().put(TimerState::new());
    rt.op_state().borrow_mut().put(PerfState::new());
    rt.op_state().borrow_mut().put(NavSignal::new());
    rt.op_state()
        .borrow_mut()
        .put(StealthState::new_with_flags(profile, false, true));
    rt.op_state().borrow_mut().put(FetchState::new(None));
    rt.op_state().borrow_mut().put(CanvasState::new());
    rt.op_state().borrow_mut().put(WebGLState::new());

    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, is_worker);
        webidl::install_wave3a(scope, is_worker);
        webidl::install_wave3b(scope, is_worker);
        webidl::install_wave4(scope, is_worker);
        webidl::install_wave5(scope, is_worker);
        webidl::install_wave6(scope, is_worker);
        webidl::install_wave7(scope, is_worker);
        webidl::dom::install_wave8(scope, is_worker);
        if !is_worker {
            install_test_el_factory(scope);
        }
    }
    rt
}

/// Test-only helper `__mkEl(tag)` that allocates an arena HTML element and wraps
/// it directly with its exact `tag_dispatch::html_tag_to_interface_id` (works
/// both before and after Slice D rewires `wrapper::wrap_node`).
fn install_test_el_factory(scope: &mut v8::PinScope) {
    fn mk_el_cb<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        mut rv: v8::ReturnValue,
    ) {
        let tag = args
            .get(0)
            .to_string(scope)
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_else(|| "div".to_string())
            .to_ascii_lowercase();
        let op_state = JsRuntime::op_state_from(scope);
        let node_id = {
            let mut st = op_state.borrow_mut();
            let ds = st.borrow_mut::<DomState>();
            ds.dom
                .create_element(QualName::with_ns(HTML_NS, tag.clone()), Vec::new())
                .to_raw()
        };
        let iface = html_tag_to_interface_id(&tag);
        if let Some(obj) = WebIdlStore::new_instance(scope, iface, DomNodeState { node_id }) {
            let weak = v8::Weak::new(scope, obj);
            DomWrapperCache::ensure(scope);
            // Seed wrapper cache via `wrap_node`-compatible cache entry if present.
            let _ = weak;
            rv.set(obj.into());
        }
    }

    let global = scope.get_current_context().global(scope);
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "__mkEl"),
        v8::Function::builder(mk_el_cb)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = global.set(scope, k.into(), f.into());
    }
}

fn eval_json(rt: &mut JsRuntime, script: &str) -> Value {
    let wrapped = format!("JSON.stringify((() => {{ {script} }})())");
    let raw = rt
        .execute_script("<test>", wrapped)
        .expect("script execution failed");
    let ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
    let local = v8::Local::new(scope, raw);
    let s = local.to_rust_string_lossy(scope);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("invalid JSON ({e}): {s}"))
}

#[test]
fn tag_dispatch_matches_chrome_148_exact_mappings() {
    // HTML standard elements
    assert_eq!(html_tag_to_interface_id("div"), InterfaceId::HtmlDivElement);
    assert_eq!(
        html_tag_to_interface_id("span"),
        InterfaceId::HtmlSpanElement
    );
    assert_eq!(
        html_tag_to_interface_id("h1"),
        InterfaceId::HtmlHeadingElement
    );
    assert_eq!(
        html_tag_to_interface_id("h6"),
        InterfaceId::HtmlHeadingElement
    );
    assert_eq!(html_tag_to_interface_id("xmp"), InterfaceId::HtmlPreElement);
    assert_eq!(
        html_tag_to_interface_id("listing"),
        InterfaceId::HtmlPreElement
    );
    assert_eq!(
        html_tag_to_interface_id("blockquote"),
        InterfaceId::HtmlQuoteElement
    );
    assert_eq!(html_tag_to_interface_id("q"), InterfaceId::HtmlQuoteElement);
    assert_eq!(html_tag_to_interface_id("ins"), InterfaceId::HtmlModElement);
    assert_eq!(html_tag_to_interface_id("del"), InterfaceId::HtmlModElement);
    assert_eq!(
        html_tag_to_interface_id("canvas"),
        InterfaceId::HtmlCanvasElement
    );
    assert_eq!(
        html_tag_to_interface_id("video"),
        InterfaceId::HtmlVideoElement
    );
    assert_eq!(
        html_tag_to_interface_id("audio"),
        InterfaceId::HtmlAudioElement
    );
    assert_eq!(
        html_tag_to_interface_id("colgroup"),
        InterfaceId::HtmlTableColElement
    );
    assert_eq!(
        html_tag_to_interface_id("td"),
        InterfaceId::HtmlTableCellElement
    );
    assert_eq!(
        html_tag_to_interface_id("th"),
        InterfaceId::HtmlTableCellElement
    );
    assert_eq!(
        html_tag_to_interface_id("thead"),
        InterfaceId::HtmlTableSectionElement
    );
    assert_eq!(
        html_tag_to_interface_id("fencedframe"),
        InterfaceId::HtmlFencedFrameElement
    );
    assert_eq!(
        html_tag_to_interface_id("geolocation"),
        InterfaceId::HtmlGeolocationElement
    );
    assert_eq!(
        html_tag_to_interface_id("selectedcontent"),
        InterfaceId::HtmlSelectedContentElement
    );

    // Plain HTMLElement tags + custom elements vs HTMLUnknownElement
    for tag in [
        "section", "article", "nav", "main", "summary", "abbr", "foo-bar", "x-widget",
    ] {
        assert_eq!(
            html_tag_to_interface_id(tag),
            InterfaceId::HtmlElement,
            "tag {tag} must map to HTMLElement"
        );
    }
    assert!(is_potential_custom_element_name("my-el"));
    assert!(!is_potential_custom_element_name("font-face"));
    assert!(!is_potential_custom_element_name("annotation-xml"));
    for unk in ["notarealelement", "keygen", "applet", "font-face"] {
        assert_eq!(
            html_tag_to_interface_id(unk),
            InterfaceId::HtmlUnknownElement,
            "tag {unk} must map to HTMLUnknownElement"
        );
    }

    // SVG + MathML + unknown XML namespace
    assert_eq!(svg_tag_to_interface_id("svg"), InterfaceId::SvgSvgElement);
    assert_eq!(
        svg_tag_to_interface_id("symbol"),
        InterfaceId::SvgSymbolElement
    );
    assert_eq!(
        InterfaceId::SvgSymbolElement.parent(),
        Some(InterfaceId::SvgGraphicsElement)
    );
    assert_eq!(
        svg_tag_to_interface_id("feGaussianBlur"),
        InterfaceId::SvgFEGaussianBlurElement
    );
    assert_eq!(svg_tag_to_interface_id("unknown"), InterfaceId::SvgElement);
    assert_eq!(
        element_interface_id(Some(SVG_NS), "a"),
        InterfaceId::SvgAElement
    );
    assert_eq!(
        element_interface_id(Some(HTML_NS), "a"),
        InterfaceId::HtmlAnchorElement
    );
    assert_eq!(
        element_interface_id(Some(MATHML_NS), "math"),
        InterfaceId::MathMlElement
    );
    assert_eq!(
        element_interface_id(Some("https://example.com/ns"), "foo"),
        InterfaceId::Element
    );
}

#[tokio::test]
async fn slice_a_surface_chains_brand_checks_and_named_ctors() {
    let mut rt = make_test_runtime(Some(presets::chrome_160_macos()), false);
    let res = eval_json(
        &mut rt,
        r#"
        const edge = (Sub, Sup) =>
            Object.getPrototypeOf(Sub.prototype) === Sup.prototype
            && Object.getPrototypeOf(Sub) === Sup;

        const directHtml = [
            'HTMLHtmlElement', 'HTMLHeadElement', 'HTMLTitleElement', 'HTMLBaseElement',
            'HTMLBodyElement', 'HTMLDivElement', 'HTMLSpanElement', 'HTMLParagraphElement',
            'HTMLHeadingElement', 'HTMLBRElement', 'HTMLHRElement', 'HTMLPreElement',
            'HTMLQuoteElement', 'HTMLOListElement', 'HTMLUListElement', 'HTMLDListElement',
            'HTMLLIElement', 'HTMLMenuElement', 'HTMLDirectoryElement', 'HTMLDataElement',
            'HTMLTimeElement', 'HTMLModElement', 'HTMLPictureElement', 'HTMLSourceElement',
            'HTMLTrackElement', 'HTMLMapElement', 'HTMLAreaElement', 'HTMLEmbedElement',
            'HTMLObjectElement', 'HTMLParamElement', 'HTMLFontElement', 'HTMLMarqueeElement',
            'HTMLFrameElement', 'HTMLFrameSetElement', 'HTMLFencedFrameElement',
            'HTMLGeolocationElement', 'HTMLSelectedContentElement', 'HTMLUnknownElement',
            'HTMLMetaElement', 'HTMLLinkElement', 'HTMLStyleElement', 'HTMLScriptElement',
            'HTMLDetailsElement', 'HTMLDialogElement', 'HTMLAnchorElement', 'HTMLImageElement',
            'HTMLCanvasElement', 'HTMLMediaElement', 'HTMLSlotElement',
            'HTMLTableElement', 'HTMLTableCaptionElement', 'HTMLTableColElement',
            'HTMLTableSectionElement', 'HTMLTableRowElement', 'HTMLTableCellElement',
        ];
        const missing = directHtml.filter((n) => typeof globalThis[n] !== 'function');
        const badChain = directHtml.filter((n) => !edge(globalThis[n], HTMLElement));
        const mediaSubOk = edge(HTMLVideoElement, HTMLMediaElement)
            && edge(HTMLAudioElement, HTMLMediaElement);
        const badToStr = directHtml.concat(['HTMLVideoElement', 'HTMLAudioElement'])
            .filter((n) => !Function.prototype.toString.call(globalThis[n]).includes('[native code]'));
        const badIllegal = directHtml.concat(['HTMLVideoElement', 'HTMLAudioElement']).filter((n) => {
            try { new globalThis[n](); return true; }
            catch (e) { return !(e instanceof TypeError); }
        });

        // Brand checks throw TypeError on `{}`
        const brandThrows = (fn) => {
            try { fn(); return false; } catch (e) { return e instanceof TypeError; }
        };
        const brands = {
            anchorHref: brandThrows(() => Object.getOwnPropertyDescriptor(HTMLAnchorElement.prototype, 'href').get.call({})),
            canvasCtx: brandThrows(() => HTMLCanvasElement.prototype.getContext.call({}, '2d')),
            mediaPlay: brandThrows(() => HTMLMediaElement.prototype.canPlayType.call({}, 'video/mp4')),
            dialogShow: brandThrows(() => HTMLDialogElement.prototype.show.call({})),
            tableInsert: brandThrows(() => HTMLTableElement.prototype.insertRow.call({})),
            divAlign: brandThrows(() => Object.getOwnPropertyDescriptor(HTMLDivElement.prototype, 'align').get.call({})),
        };

        // Named constructors Image & Audio
        const img = new Image(120, 80);
        const aud = new Audio('https://cdn.example/s.mp3');
        const imgCallThrows = brandThrows(() => Image());
        const audCallThrows = brandThrows(() => Audio());

        return {
            missing,
            badChain,
            mediaSubOk,
            badToStr,
            badIllegal,
            brands,
            imageNamed: {
                protoSame: Image.prototype === HTMLImageElement.prototype,
                ctorDistinct: Image !== HTMLImageElement,
                inst: img instanceof HTMLImageElement && img instanceof HTMLElement,
                dims: [img.width, img.height, img.naturalWidth, img.naturalHeight, img.complete],
                attrs: [img.getAttribute('width'), img.getAttribute('height')],
                callThrows: imgCallThrows,
                nativeStr: Function.prototype.toString.call(Image).includes('[native code]'),
            },
            audioNamed: {
                protoSame: Audio.prototype === HTMLAudioElement.prototype,
                ctorDistinct: Audio !== HTMLAudioElement,
                inst: aud instanceof HTMLAudioElement && aud instanceof HTMLMediaElement,
                preload: aud.getAttribute('preload'),
                src: aud.src,
                callThrows: audCallThrows,
                nativeStr: Function.prototype.toString.call(Audio).includes('[native code]'),
            },
        };
        "#,
    );

    assert_eq!(res["missing"], serde_json::json!([]));
    assert_eq!(res["badChain"], serde_json::json!([]));
    assert_eq!(res["mediaSubOk"], true);
    assert_eq!(res["badToStr"], serde_json::json!([]));
    assert_eq!(res["badIllegal"], serde_json::json!([]));
    for (k, v) in res["brands"].as_object().unwrap() {
        assert_eq!(v, true, "brand check {k} failed: {res}");
    }
    assert_eq!(res["imageNamed"]["protoSame"], true);
    assert_eq!(res["imageNamed"]["ctorDistinct"], true);
    assert_eq!(res["imageNamed"]["inst"], true);
    assert_eq!(
        res["imageNamed"]["dims"],
        serde_json::json!([120, 80, 120, 80, true])
    );
    assert_eq!(res["imageNamed"]["attrs"], serde_json::json!(["120", "80"]));
    assert_eq!(res["imageNamed"]["callThrows"], true);
    assert_eq!(res["imageNamed"]["nativeStr"], true);
    assert_eq!(res["audioNamed"]["protoSame"], true);
    assert_eq!(res["audioNamed"]["ctorDistinct"], true);
    assert_eq!(res["audioNamed"]["inst"], true);
    assert_eq!(res["audioNamed"]["preload"], "auto");
    assert_eq!(res["audioNamed"]["src"], "https://cdn.example/s.mp3");
    assert_eq!(res["audioNamed"]["callThrows"], true);
    assert_eq!(res["audioNamed"]["nativeStr"], true);
}

#[tokio::test]
async fn slice_a_anchor_media_canvas_script_dialog_slot_and_tables() {
    let mut rt = make_test_runtime(Some(presets::chrome_160_macos()), false);
    let res = eval_json(
        &mut rt,
        r#"
        // 1. HTMLAnchorElement URL decomposition + relList + text
        const a = __mkEl('a');
        a.href = '/docs/guide?k=1#top';
        const aUrl1 = [a.href, a.origin, a.protocol, a.hostname, a.pathname, a.search, a.hash, a.toString()];
        a.pathname = '/v2/api';
        a.search = '?q=rust';
        a.hash = '#sec';
        const aUrl2 = [a.href, a.getAttribute('href')];
        a.rel = 'noopener noreferrer';
        const relSame = a.relList === a.relList && a.relList instanceof DOMTokenList && a.relList.contains('noopener');
        a.text = 'Read docs';
        const aTextOk = a.text === 'Read docs' && a.textContent === 'Read docs';
        // IPv6 + port & port-preserving host setter (WHATWG URL)
        a.href = 'https://example.test/p';
        a.host = '[::1]:8080';
        const aHostIpv6 = [a.hostname, a.port, a.host];
        a.host = 'other.test';
        const aHostPreserve = [a.hostname, a.port, a.host];
        a.host = '[2001:db8::2]';
        const aHostIpv6Preserve = [a.hostname, a.port, a.host];

        // 2. HTMLCanvasElement native context + toDataURL + transferControlToOffscreen
        const cv = __mkEl('canvas');
        const cvInit = [cv instanceof HTMLCanvasElement, cv.width, cv.height];
        cv.width = 64; cv.height = 32;
        const ctx = cv.getContext('2d');
        ctx.fillStyle = '#ff0000';
        ctx.fillRect(0, 0, 10, 10);
        const pngOk = cv.toDataURL().startsWith('data:image/png;base64,');
        const cv2 = __mkEl('canvas');
        const oc = cv2.transferControlToOffscreen();
        let resizeAfterTransferErr = '';
        try { cv2.width = 10; } catch (e) { resizeAfterTransferErr = e.name; }

        // 3. HTMLMediaElement / HTMLVideoElement
        const vid = __mkEl('video');
        const codecs = [
            vid.canPlayType('video/mp4; codecs="avc1.42E01E"'),
            vid.canPlayType('video/mp4'),
            vid.canPlayType('video/bogus-codec'),
        ];
        const constsOk = HTMLMediaElement.NETWORK_EMPTY === 0
            && HTMLMediaElement.HAVE_ENOUGH_DATA === 4
            && vid.HAVE_METADATA === 1;
        const initPaused = vid.paused;
        vid.play();
        const playingPaused = vid.paused;
        vid.pause();
        const pausedAgain = vid.paused;
        let volErr = '';
        try { vid.volume = 1.5; } catch (e) { volErr = e.name; }
        const trOk = vid.buffered instanceof TimeRanges && vid.buffered.length === 0;
        const hasRvfc = typeof vid.requestVideoFrameCallback === 'function'
            && typeof vid.cancelVideoFrameCallback === 'function';

        // 4. HTMLScriptElement, HTMLLinkElement, HTMLStyleElement
        const scriptSupports = [
            HTMLScriptElement.supports('classic'),
            HTMLScriptElement.supports('module'),
            HTMLScriptElement.supports('importmap'),
            HTMLScriptElement.supports('speculationrules'),
            HTMLScriptElement.supports('text/plain'),
        ];
        const st = __mkEl('style');
        st.textContent = '.a { color: red; }';
        const discSheetNull = st.sheet === null;
        document.documentElement || document.appendChild(__mkEl('html'));
        document.firstChild.appendChild(st);
        const connSheetOk = st.sheet instanceof CSSStyleSheet && st.sheet === st.sheet;

        // 5. HTMLDialogElement
        const dlg = __mkEl('dialog');
        let disconnModalErr = '';
        try { dlg.showModal(); } catch (e) { disconnModalErr = e.name; }
        document.firstChild.appendChild(dlg);
        let events = [];
        dlg.addEventListener('cancel', () => events.push('cancel'));
        dlg.addEventListener('close', () => events.push('close'));
        dlg.showModal();
        const modalOpen = dlg.open;
        let doubleModalErr = '';
        try { dlg.showModal(); } catch (e) { doubleModalErr = e.name; }
        dlg.requestClose('ok-val');
        const dialogDone = [!dlg.open, dlg.returnValue, events.join(',')];

        // 6. HTMLSlotElement (shadow DOM + flatten fallback)
        const host = __mkEl('div');
        const sr = host.attachShadow({ mode: 'open' });
        const slot = __mkEl('slot');
        const fb = __mkEl('span');
        slot.appendChild(fb);
        sr.appendChild(slot);
        const slotFlat = slot.assignedElements({ flatten: true }).length;
        const lightChild = __mkEl('p');
        host.appendChild(lightChild);
        const slotLight = slot.assignedElements().length;

        // 7. HTMLTableElement + Row + Cell + Section
        const tbl = __mkEl('table');
        const cap = tbl.createCaption();
        const th = tbl.createTHead();
        const tf = tbl.createTFoot();
        const rHead = th.insertRow();
        const rFoot = tf.insertRow();
        const rBody = tbl.insertRow(1);
        const c0 = rBody.insertCell();
        const c1 = rBody.insertCell(0);
        c0.colSpan = 0; // clamped to 1
        const tableOk = tbl.caption === cap
            && tbl.tHead === th
            && tbl.tFoot === tf
            && tbl.rows.length === 3
            && rHead.rowIndex === 0
            && rBody.rowIndex === 1
            && rFoot.rowIndex === 2
            && c1.cellIndex === 0
            && c0.cellIndex === 1
            && c0.colSpan === 1;
        tbl.deleteRow(1);
        const tableAfterDel = tbl.rows.length === 2;
        // Like in Chrome, the old section is out of the table before it turns
        // out that the new one holds the table.
        const cycleCheck = (tag, prop, createFn) => {
            const outer = document.createElement(tag);
            const inner = document.createElement('table');
            const existing = inner[createFn]();
            outer.appendChild(inner);
            let err = '';
            try { inner[prop] = outer; } catch (e) { err = e.name; }
            return err === 'HierarchyRequestError'
                && inner[prop] === null && existing.parentNode === null
                && inner.parentNode === outer
                && outer.firstChild === inner;
        };
        const tableCycleOk = cycleCheck('caption', 'caption', 'createCaption')
            && cycleCheck('thead', 'tHead', 'createTHead')
            && cycleCheck('tfoot', 'tFoot', 'createTFoot');

        // 8. HTMLObjectElement.prototype.validity
        const objEl = document.createElement('object');
        let objValBrandThrows = false;
        try {
            Object.getOwnPropertyDescriptor(HTMLObjectElement.prototype, 'validity').get.call({});
        } catch (e) {
            objValBrandThrows = e instanceof TypeError;
        }
        const objValidity = {
            isObj: objEl instanceof HTMLObjectElement,
            isVs: objEl.validity instanceof ValidityState,
            sameObj: objEl.validity === objEl.validity,
            valid: objEl.validity?.valid === true,
            valueMissing: objEl.validity?.valueMissing === false,
            willValidate: objEl.willValidate,
            brandThrows: objValBrandThrows,
        };

        return {
            aUrl1, aUrl2, relSame, aTextOk,
            aHostIpv6, aHostPreserve, aHostIpv6Preserve,
            cvInit, pngOk, ocOk: oc instanceof OffscreenCanvas, resizeAfterTransferErr,
            codecs, constsOk, initPaused, playingPaused, pausedAgain, volErr, trOk, hasRvfc,
            scriptSupports, discSheetNull, connSheetOk,
            disconnModalErr, modalOpen, doubleModalErr, dialogDone,
            slotFlat, slotLight,
            tableOk, tableAfterDel, tableCycleOk, objValidity,
        };
        "#,
    );

    assert_eq!(
        res["aUrl1"],
        serde_json::json!([
            "https://example.test/docs/guide?k=1#top",
            "https://example.test",
            "https:",
            "example.test",
            "/docs/guide",
            "?k=1",
            "#top",
            "https://example.test/docs/guide?k=1#top",
        ])
    );
    assert_eq!(
        res["aUrl2"],
        serde_json::json!([
            "https://example.test/v2/api?q=rust#sec",
            "https://example.test/v2/api?q=rust#sec",
        ])
    );
    assert_eq!(res["relSame"], true);
    assert_eq!(res["aTextOk"], true);
    assert_eq!(
        res["aHostIpv6"],
        serde_json::json!(["[::1]", "8080", "[::1]:8080"])
    );
    assert_eq!(
        res["aHostPreserve"],
        serde_json::json!(["other.test", "8080", "other.test:8080"])
    );
    assert_eq!(
        res["aHostIpv6Preserve"],
        serde_json::json!(["[2001:db8::2]", "8080", "[2001:db8::2]:8080"])
    );
    assert_eq!(res["cvInit"], serde_json::json!([true, 300, 150]));
    assert_eq!(res["pngOk"], true);
    assert_eq!(res["ocOk"], true);
    assert_eq!(res["resizeAfterTransferErr"], "InvalidStateError");
    assert_eq!(res["codecs"], serde_json::json!(["probably", "maybe", ""]));
    assert_eq!(res["constsOk"], true);
    assert_eq!(res["initPaused"], true);
    assert_eq!(res["playingPaused"], false);
    assert_eq!(res["pausedAgain"], true);
    assert_eq!(res["volErr"], "IndexSizeError");
    assert_eq!(res["trOk"], true);
    assert_eq!(res["hasRvfc"], true);
    assert_eq!(
        res["scriptSupports"],
        serde_json::json!([true, true, true, true, false])
    );
    assert_eq!(res["discSheetNull"], true);
    assert_eq!(res["connSheetOk"], true);
    assert_eq!(res["disconnModalErr"], "InvalidStateError");
    assert_eq!(res["modalOpen"], true);
    assert_eq!(res["doubleModalErr"], "InvalidStateError");
    assert_eq!(
        res["dialogDone"],
        serde_json::json!([true, "ok-val", "cancel,close"])
    );
    assert_eq!(res["slotFlat"], 1);
    assert_eq!(res["slotLight"], 1);
    assert_eq!(res["tableOk"], true);
    assert_eq!(res["tableAfterDel"], true);
    assert_eq!(res["tableCycleOk"], true);
    assert_eq!(
        res["objValidity"],
        serde_json::json!({
            "isObj": true,
            "isVs": true,
            "sameObj": true,
            "valid": true,
            "valueMissing": true,
            "willValidate": false,
            "brandThrows": true,
        })
    );
}

#[tokio::test]
async fn slice_a_gecko_ua_hides_rvfc_and_worker_exposes_zero_html_elements() {
    // 1. Gecko UA must NOT expose requestVideoFrameCallback / cancelVideoFrameCallback
    let mut gecko_profile = presets::chrome_160_macos();
    gecko_profile.user_agent =
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:132.0) Gecko/20100101 Firefox/132.0"
            .to_string();
    let mut gecko_rt = make_test_runtime(Some(gecko_profile), false);
    let rvfc_res = eval_json(
        &mut gecko_rt,
        r#"
        return {
            hasReq: 'requestVideoFrameCallback' in HTMLVideoElement.prototype,
            hasCancel: 'cancelVideoFrameCallback' in HTMLVideoElement.prototype,
        };
        "#,
    );
    assert_eq!(rvfc_res["hasReq"], false);
    assert_eq!(rvfc_res["hasCancel"], false);

    // 2. Worker realm must expose ZERO Wave 8 HTML interfaces or named Image/Audio ctors
    let mut worker_rt = make_test_runtime(Some(presets::chrome_160_macos()), true);
    let w_res = eval_json(
        &mut worker_rt,
        r#"
        const forbidden = [
            'HTMLDivElement', 'HTMLAnchorElement', 'HTMLImageElement', 'HTMLCanvasElement',
            'HTMLMediaElement', 'HTMLVideoElement', 'HTMLAudioElement', 'HTMLTableElement',
            'HTMLDialogElement', 'HTMLScriptElement', 'Image', 'Audio',
        ];
        return { leaked: forbidden.filter((k) => k in globalThis) };
        "#,
    );
    assert_eq!(w_res["leaked"], serde_json::json!([]));
}

#[tokio::test]
async fn slice_a_child_realm_distinct_and_cyclic_gc_reclamation() {
    let mut rt = make_test_runtime(Some(presets::chrome_160_macos()), false);

    // 1. Child realm distinctness for Slice A constructors & Image/Audio named ctors
    {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_g = v8::Local::new(scope, &main_ctx).global(scope);
        let (_child_ctx_g, child_g_g) = create_child_realm(scope).expect("child realm");
        let child_g = v8::Local::new(scope, &child_g_g);

        for name in [
            "HTMLDivElement",
            "HTMLAnchorElement",
            "HTMLImageElement",
            "HTMLCanvasElement",
            "HTMLMediaElement",
            "HTMLVideoElement",
            "HTMLAudioElement",
            "HTMLTableElement",
            "Image",
            "Audio",
        ] {
            let k = v8::String::new(scope, name).unwrap();
            let pv = parent_g.get(scope, k.into()).unwrap();
            let cv = child_g.get(scope, k.into()).unwrap();
            assert!(cv.is_function(), "child realm missing {name}");
            assert!(
                !pv.strict_equals(cv),
                "child realm {name} must be distinct from parent"
            );
        }
    }

    // 2. Cyclic GC reclamation + warm reuse
    let baseline = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    let _ = eval_json(
        &mut rt,
        r#"
        for (let i = 0; i < 60; i++) {
            const img = new Image(10, 10);
            const aud = new Audio('https://example.test/a.mp3');
            aud.srcObject = { selfRef: aud, img };
            img._cyc = aud;
            const a = __mkEl('a');
            a.href = 'https://example.test/x';
            a._rl = a.relList;
            a._rl._back = a;
            const cv = __mkEl('canvas');
            const c2d = cv.getContext('2d');
            cv._cyc = c2d;
        }
        return { ok: true };
        "#,
    );
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::dom::reset_wave8_for_reuse(scope);
        webidl::reset_for_reuse(scope);
    }
    for _ in 0..5 {
        rt.v8_isolate().low_memory_notification();
    }
    let after = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after <= baseline + 5,
        "expected cyclic Slice A graphs to be reclaimed by GC (baseline={baseline}, after={after})"
    );
}
