//! Integration tests for Wave 8 Slice C native V8 SVG Element hierarchy
//! (`InterfaceId 354..=424`), `MathMLElement` (`343`), `DOMParser` (`349`),
//! `XMLSerializer` (`350`), `XMLDocument` (`351`), `CDATASection` (`352`), and
//! `ProcessingInstruction` (`353`).

use chromia::dom::Dom;
use chromia::js_runtime::extensions::dom_ext::dom_extension;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::state::DomState;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::store::WebIdlStore;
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

fn fresh_svg_xml_runtime(is_worker: bool) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![dom_extension::init()],
        ..Default::default()
    });
    {
        let op_state = rt.op_state();
        let mut st = op_state.borrow_mut();
        st.put(DomState::new(Dom::new()));
    }
    {
        deno_core::scope!(scope, &mut rt);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, is_worker);
        webidl::install_wave3a(scope, is_worker);
        webidl::install_wave3b(scope, is_worker);
        webidl::dom::install_wave8(scope, is_worker);
    }
    rt
}

#[tokio::test]
async fn svg_xml_mathml_hierarchy_constants_brands_and_worker_exclusion() {
    let mut rt = fresh_svg_xml_runtime(false);
    let res = eval_async_str(
        &mut rt,
        r#"(async () => {
            const parents = [
                ['MathMLElement', 'Element', 0],
                ['DOMParser', 'Object', 0],
                ['XMLSerializer', 'Object', 0],
                ['XMLDocument', 'Document', 0],
                ['CDATASection', 'Text', 0],
                ['ProcessingInstruction', 'CharacterData', 0],
                ['SVGAnimatedString', 'Object', 0],
                ['SVGElement', 'Element', 0],
                ['SVGGraphicsElement', 'SVGElement', 0],
                ['SVGGeometryElement', 'SVGGraphicsElement', 0],
                ['SVGCircleElement', 'SVGGeometryElement', 0],
                ['SVGEllipseElement', 'SVGGeometryElement', 0],
                ['SVGLineElement', 'SVGGeometryElement', 0],
                ['SVGPathElement', 'SVGGeometryElement', 0],
                ['SVGPolygonElement', 'SVGGeometryElement', 0],
                ['SVGPolylineElement', 'SVGGeometryElement', 0],
                ['SVGRectElement', 'SVGGeometryElement', 0],
                ['SVGAElement', 'SVGGraphicsElement', 0],
                ['SVGDefsElement', 'SVGGraphicsElement', 0],
                ['SVGForeignObjectElement', 'SVGGraphicsElement', 0],
                ['SVGGElement', 'SVGGraphicsElement', 0],
                ['SVGImageElement', 'SVGGraphicsElement', 0],
                ['SVGSVGElement', 'SVGGraphicsElement', 0],
                ['SVGSwitchElement', 'SVGGraphicsElement', 0],
                ['SVGSymbolElement', 'SVGGraphicsElement', 0],
                ['SVGUseElement', 'SVGGraphicsElement', 0],
                ['SVGTextContentElement', 'SVGGraphicsElement', 0],
                ['SVGTextPathElement', 'SVGTextContentElement', 0],
                ['SVGTextPositioningElement', 'SVGTextContentElement', 0],
                ['SVGTextElement', 'SVGTextPositioningElement', 0],
                ['SVGTSpanElement', 'SVGTextPositioningElement', 0],
                ['SVGGradientElement', 'SVGElement', 0],
                ['SVGLinearGradientElement', 'SVGGradientElement', 0],
                ['SVGRadialGradientElement', 'SVGGradientElement', 0],
                ['SVGAnimationElement', 'SVGElement', 0],
                ['SVGAnimateElement', 'SVGAnimationElement', 0],
                ['SVGAnimateMotionElement', 'SVGAnimationElement', 0],
                ['SVGAnimateTransformElement', 'SVGAnimationElement', 0],
                ['SVGSetElement', 'SVGAnimationElement', 0],
                ['SVGComponentTransferFunctionElement', 'SVGElement', 0],
                ['SVGFEFuncAElement', 'SVGComponentTransferFunctionElement', 0],
                ['SVGFEFuncBElement', 'SVGComponentTransferFunctionElement', 0],
                ['SVGFEFuncGElement', 'SVGComponentTransferFunctionElement', 0],
                ['SVGFEFuncRElement', 'SVGComponentTransferFunctionElement', 0],
                ['SVGClipPathElement', 'SVGElement', 0],
                ['SVGDescElement', 'SVGElement', 0],
                ['SVGFilterElement', 'SVGElement', 0],
                ['SVGMPathElement', 'SVGElement', 0],
                ['SVGMarkerElement', 'SVGElement', 0],
                ['SVGMaskElement', 'SVGElement', 0],
                ['SVGMetadataElement', 'SVGElement', 0],
                ['SVGPatternElement', 'SVGElement', 0],
                ['SVGScriptElement', 'SVGElement', 0],
                ['SVGStopElement', 'SVGElement', 0],
                ['SVGStyleElement', 'SVGElement', 0],
                ['SVGTitleElement', 'SVGElement', 0],
                ['SVGViewElement', 'SVGElement', 0],
                ['SVGFEBlendElement', 'SVGElement', 0],
                ['SVGFEColorMatrixElement', 'SVGElement', 0],
                ['SVGFEComponentTransferElement', 'SVGElement', 0],
                ['SVGFECompositeElement', 'SVGElement', 0],
                ['SVGFEConvolveMatrixElement', 'SVGElement', 0],
                ['SVGFEDiffuseLightingElement', 'SVGElement', 0],
                ['SVGFEDisplacementMapElement', 'SVGElement', 0],
                ['SVGFEDistantLightElement', 'SVGElement', 0],
                ['SVGFEDropShadowElement', 'SVGElement', 0],
                ['SVGFEFloodElement', 'SVGElement', 0],
                ['SVGFEGaussianBlurElement', 'SVGElement', 0],
                ['SVGFEImageElement', 'SVGElement', 0],
                ['SVGFEMergeElement', 'SVGElement', 0],
                ['SVGFEMergeNodeElement', 'SVGElement', 0],
                ['SVGFEMorphologyElement', 'SVGElement', 0],
                ['SVGFEOffsetElement', 'SVGElement', 0],
                ['SVGFEPointLightElement', 'SVGElement', 0],
                ['SVGFESpecularLightingElement', 'SVGElement', 0],
                ['SVGFESpotLightElement', 'SVGElement', 0],
                ['SVGFETileElement', 'SVGElement', 0],
                ['SVGFETurbulenceElement', 'SVGElement', 0],
            ];
            for (const [name, parent, len] of parents) {
                const fn = globalThis[name];
                if (typeof fn !== 'function') return 'missing:' + name;
                if (fn.length !== len) return 'len:' + name;
                if (!Function.prototype.toString.call(fn).includes('[native code]'))
                    return 'not_native:' + name;
                if (fn.prototype[Symbol.toStringTag] !== name) return 'tag:' + name;
                const actualParent = Object.getPrototypeOf(fn.prototype).constructor.name;
                if (actualParent !== parent) return 'parent:' + name + '=' + actualParent;
            }
            // Slimmed SVGElement: getBBox / getComputedTextLength live on SVGGraphicsElement / SVGTextContentElement
            if ('getBBox' in SVGElement.prototype) return 'bbox_still_on_svgelement';
            if ('getComputedTextLength' in SVGElement.prototype) return 'ctl_still_on_svgelement';
            if (typeof SVGGraphicsElement.prototype.getBBox !== 'function') return 'no_svgg_bbox';
            if (typeof SVGTextContentElement.prototype.getComputedTextLength !== 'function') return 'no_txt_ctl';

            // Key Chrome 148 enum constants on ctor & prototype
            const constChecks = [
                [SVGSVGElement, 'SVG_ZOOMANDPAN_MAGNIFY', 2],
                [SVGTextContentElement, 'LENGTHADJUST_SPACINGANDGLYPHS', 2],
                [SVGTextPathElement, 'TEXTPATH_SPACINGTYPE_EXACT', 2],
                [SVGGradientElement, 'SVG_SPREADMETHOD_REPEAT', 3],
                [SVGComponentTransferFunctionElement, 'SVG_FECOMPONENTTRANSFER_TYPE_GAMMA', 5],
                [SVGMarkerElement, 'SVG_MARKER_ORIENT_ANGLE', 2],
                [SVGFEBlendElement, 'SVG_FEBLEND_MODE_LUMINOSITY', 16],
                [SVGFEColorMatrixElement, 'SVG_FECOLORMATRIX_TYPE_LUMINANCETOALPHA', 4],
                [SVGFECompositeElement, 'SVG_FECOMPOSITE_OPERATOR_ARITHMETIC', 6],
                [SVGFEConvolveMatrixElement, 'SVG_EDGEMODE_NONE', 3],
                [SVGFEDisplacementMapElement, 'SVG_CHANNEL_A', 4],
                [SVGFEMorphologyElement, 'SVG_MORPHOLOGY_OPERATOR_DILATE', 2],
                [SVGFETurbulenceElement, 'SVG_STITCHTYPE_NOSTITCH', 2],
            ];
            for (const [ctor, prop, val] of constChecks) {
                if (ctor[prop] !== val || ctor.prototype[prop] !== val)
                    return 'const:' + ctor.name + '.' + prop;
            }

            // Illegal ctors throw TypeError; brand checks reject plain objects
            for (const n of ['SVGAnimatedString', 'SVGGraphicsElement', 'SVGPathElement',
                             'MathMLElement', 'XMLDocument', 'CDATASection', 'ProcessingInstruction']) {
                try { new globalThis[n](); return 'illegal_ok:' + n; }
                catch (e) { if (!(e instanceof TypeError)) return 'illegal_err:' + n; }
            }
            try { SVGGraphicsElement.prototype.getBBox.call({}); return 'brand_bbox_ok'; }
            catch (e) { if (!(e instanceof TypeError)) return 'brand_bbox_err'; }
            const decP = SVGImageElement.prototype.decode.call({});
            if (!(decP instanceof Promise)) return 'decode_sync';
            try { await decP; return 'decode_brand_ok'; }
            catch (e) { if (!(e instanceof TypeError)) return 'decode_brand_err'; }
            return 'ok';
        })()"#,
    )
    .await;
    assert_eq!(res, "ok");

    // All 77 Slice C interfaces are `[Exposed=Window]` only (absent in Worker).
    let mut worker_rt = fresh_svg_xml_runtime(true);
    assert_eq!(
        eval_str(
            &mut worker_rt,
            r#"(() => {
                for (const n of ['MathMLElement', 'DOMParser', 'XMLSerializer', 'XMLDocument',
                                 'CDATASection', 'ProcessingInstruction', 'SVGAnimatedString',
                                 'SVGElement', 'SVGGraphicsElement', 'SVGGeometryElement',
                                 'SVGSVGElement', 'SVGPathElement', 'SVGTextElement', 'SVGFEBlendElement']) {
                    if (n in globalThis) return 'w_leaked:' + n;
                }
                return 'ok';
            })()"#
        ),
        "ok"
    );
}

#[tokio::test]
async fn svg_animated_string_geometry_text_and_svgsvg_methods() {
    let mut rt = fresh_svg_xml_runtime(false);
    let res = eval_async_str(
        &mut rt,
        r##"(async () => {
            const parser = new DOMParser();
            const svgDoc = parser.parseFromString(
                `<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100" class="root-svg">
                    <rect id="r1" x="10" y="20" width="50" height="30"/>
                    <circle id="c1" cx="50" cy="50" r="10"/>
                    <line id="l1" x1="0" y1="0" x2="3" y2="4"/>
                    <text id="t1" x="5" y="20" font-size="16">Hello</text>
                    <a id="a1" xlink:href="#sec" target="_blank" rel="noopener external"/>
                    <image id="img1" href="pic.png" crossOrigin="anonymous"/>
                    <style id="st1" media="screen">.x{}</style>
                    <view id="v1"/>
                </svg>`,
                'image/svg+xml'
            );
            if (!(svgDoc instanceof XMLDocument) || !(svgDoc instanceof Document)) return 'not_xmldoc';
            if (svgDoc.contentType !== 'image/svg+xml') return 'svg_ct:' + svgDoc.contentType;
            const svg = svgDoc.documentElement;
            const rect = svgDoc.querySelector('#r1');
            const circ = svgDoc.querySelector('#c1');
            const line = svgDoc.querySelector('#l1');
            const text = svgDoc.querySelector('#t1');
            const link = svgDoc.querySelector('#a1');
            const img = svgDoc.querySelector('#img1');
            const st = svgDoc.querySelector('#st1');
            const view = svgDoc.querySelector('#v1');
            if (!(svg instanceof SVGSVGElement) || !(rect instanceof SVGRectElement) ||
                !(circ instanceof SVGCircleElement) || !(line instanceof SVGLineElement) ||
                !(text instanceof SVGTextElement) || !(link instanceof SVGAElement) ||
                !(img instanceof SVGImageElement) || !(st instanceof SVGStyleElement) ||
                !(view instanceof SVGViewElement))
                return 'exact_svg_subtypes';

            // SVGAnimatedString (className + href + xlink:href fallback + [SameObject])
            if (!(svg.className instanceof SVGAnimatedString)) return 'cn_not_animstr';
            if (svg.className !== svg.className) return 'cn_not_same';
            if (svg.className.baseVal !== 'root-svg' || svg.className.animVal !== 'root-svg') return 'cn_init';
            svg.className.baseVal = 'updated-svg';
            if (svg.getAttribute('class') !== 'updated-svg' || svg.className.animVal !== 'updated-svg') return 'cn_set';
            if (!(link.href instanceof SVGAnimatedString) || link.href.baseVal !== '#sec') return 'xlink_href';
            if (!(link.target instanceof SVGAnimatedString) || link.target.baseVal !== '_blank') return 'a_target';
            if (!link.relList.contains('noopener')) return 'a_rellist';

            // SVGGraphicsElement & SVGGeometryElement
            const rb = rect.getBBox();
            if (!(rb instanceof DOMRect) || rb.x !== 10 || rb.y !== 20 || rb.width !== 50 || rb.height !== 30)
                return 'rect_bbox';
            if (!(rect.getCTM() instanceof DOMMatrix) || !(rect.getScreenCTM() instanceof DOMMatrix))
                return 'ctm';
            if (rect.nearestViewportElement !== svgDoc.documentElement) return 'nearest_vp';
            if (Math.abs(circ.getTotalLength() - 2 * Math.PI * 10) > 1e-6) return 'circ_len';
            if (Math.abs(rect.getTotalLength() - 160) > 1e-6) return 'rect_len';
            if (Math.abs(line.getTotalLength() - 5) > 1e-6) return 'line_len';
            const pt = rect.getPointAtLength(80);
            if (!(pt instanceof DOMPoint) || !Number.isFinite(pt.x)) return 'point_at_len';
            // Throwing valueOf propagates without being swallowed
            const boom = new Error('boom-len');
            try { rect.getPointAtLength({ valueOf() { throw boom; } }); return 'len_throw_ok'; }
            catch (e) { if (e !== boom) return 'len_throw_err'; }

            // SVGTextContentElement
            if (text.getNumberOfChars() !== 5) return 'num_chars';
            const fullLen = text.getComputedTextLength();
            if (!(fullLen > 0) || !(text.getSubStringLength(0, 2) < fullLen)) return 'sub_len';
            const ext0 = text.getExtentOfChar(0);
            const sp0 = text.getStartPositionOfChar(0);
            const ep0 = text.getEndPositionOfChar(0);
            if (!(ext0 instanceof DOMRect) || !(sp0 instanceof DOMPoint) || !(ep0 instanceof DOMPoint) || ep0.x <= sp0.x)
                return 'char_ext';
            try { text.getExtentOfChar(99); return 'oob_ok'; }
            catch (e) { if (!(e instanceof DOMException) || e.name !== 'IndexSizeError') return 'oob_err'; }
            try { text.getSubStringLength(-1, 2); return 'neg_sub_ok'; }
            catch (e) { if (!(e instanceof DOMException) || e.name !== 'IndexSizeError') return 'neg_sub_err'; }
            try { text.selectSubString(-1, 1); return 'neg_sel_ok'; }
            catch (e) { if (!(e instanceof DOMException) || e.name !== 'IndexSizeError') return 'neg_sel_err'; }

            // SVGSVGElement + SVGImageElement + SVGStyleElement
            if (!(svg.createSVGPoint() instanceof DOMPoint)) return 'create_pt';
            if (!(svg.createSVGRect() instanceof DOMRect)) return 'create_rect';
            if (!(svg.createSVGMatrix() instanceof DOMMatrix)) return 'create_mat';
            if (svg.currentScale !== 1) return 'scale_init';
            svg.currentScale = 2.5;
            if (svg.currentScale !== 2.5) return 'scale_set';
            if (svg.zoomAndPan !== SVGSVGElement.SVG_ZOOMANDPAN_MAGNIFY) return 'zoom_init';
            if (svg.getCurrentTime() !== 0) return 'time_init';
            svg.setCurrentTime(4.5);
            if (svg.getCurrentTime() !== 4.5) return 'time_set';
            if (view.zoomAndPan !== SVGViewElement.SVG_ZOOMANDPAN_MAGNIFY) return 'view_zoom_init';
            view.zoomAndPan = SVGViewElement.SVG_ZOOMANDPAN_DISABLE;
            if (view.zoomAndPan !== 1) return 'view_zoom_set';
            if (svg.getElementById('r1') !== svgDoc.querySelector('#r1')) return 'svg_gebi';
            await img.decode();
            if (img.crossOrigin !== 'anonymous' || img.decoding !== 'auto') return 'img_attrs';
            if (st.media !== 'screen' || st.disabled !== false) return 'st_attrs';
            st.disabled = true;
            if (st.disabled !== true) return 'st_disabled';
            return 'ok';
        })()"##,
    )
    .await;
    assert_eq!(res, "ok");
}

#[tokio::test]
async fn dom_parser_xml_serializer_mathml_pi_child_realm_and_gc() {
    let mut rt = fresh_svg_xml_runtime(false);
    let res = eval_str(
        &mut rt,
        r#"(() => {
            const parser = new DOMParser();
            const ser = new XMLSerializer();

            // 1. HTML parsing -> Document (not XMLDocument)
            const hdoc = parser.parseFromString('<div id="p">a &amp; b</div>', 'text/html');
            if (!(hdoc instanceof Document) || (hdoc instanceof XMLDocument)) return 'html_doc_type';
            if (hdoc.contentType !== 'text/html') return 'html_ct:' + hdoc.contentType;
            if (hdoc.querySelector('#p').textContent !== 'a & b') return 'html_text';
            const hser = ser.serializeToString(hdoc.querySelector('#p'));
            if (!hser.includes('id="p"') || !hser.includes('a &amp; b')) return 'html_ser:' + hser;

            // 2. XML parsing -> XMLDocument + ProcessingInstruction + CDATA + entities + round-trip
            const xdoc = parser.parseFromString(
                '<?xml version="1.0"?><?my-pi foo="bar"?><root><!-- c --><item k="1&lt;2"><![CDATA[<raw>]]></item></root>',
                'application/xml'
            );
            if (!(xdoc instanceof XMLDocument)) return 'xml_doc_type';
            if (xdoc.contentType !== 'application/xml') return 'xml_ct:' + xdoc.contentType;
            if (xdoc.documentElement.localName !== 'root') return 'xml_root:' + xdoc.documentElement.localName;
            const pi = xdoc.firstChild;
            if (!(pi instanceof ProcessingInstruction) || pi.target !== 'my-pi' || pi.sheet !== null)
                return 'pi_check';
            const item = xdoc.querySelector('item');
            if (!item || item.getAttribute('k') !== '1<2' || item.textContent !== '<raw>')
                return 'xml_item';
            const roundTrip = ser.serializeToString(xdoc);
            if (!roundTrip.includes('<?my-pi foo="bar"?>') || !roundTrip.includes('k="1&lt;2"') || !roundTrip.includes('&lt;raw&gt;'))
                return 'xml_ser:' + roundTrip;

            // 3. Invalid MIME & malformed XML (unclosed, multi-root, root CDATA) & non-Node serializer rejection
            try { parser.parseFromString('<x/>', 'text/plain'); return 'bad_mime_ok'; }
            catch (e) { if (!(e instanceof TypeError)) return 'bad_mime_err'; }
            const badDoc = parser.parseFromString('<root><unclosed></root>', 'text/xml');
            if (badDoc.documentElement.localName !== 'parsererror') return 'malformed_no_err';
            const multiRoot = parser.parseFromString('<a/><b/>', 'application/xml');
            if (multiRoot.documentElement.localName !== 'parsererror') return 'multi_root_no_err';
            const rootCdata = parser.parseFromString('<![CDATA[x]]><a/>', 'application/xml');
            if (rootCdata.documentElement.localName !== 'parsererror') return 'root_cdata_no_err';
            try { ser.serializeToString({}); return 'bad_ser_ok'; }
            catch (e) { if (!(e instanceof TypeError)) return 'bad_ser_err'; }

            // 4. MathMLElement
            const mdoc = parser.parseFromString('<math xmlns="http://www.w3.org/1998/Math/MathML" data-k="v" autofocus=""><mi>x</mi></math>', 'application/xml');
            const math = mdoc.documentElement;
            if (!(math instanceof MathMLElement) || math.dataset.k !== 'v' || math.autofocus !== true)
                return 'mathml';
            math.tabIndex = 3;
            if (math.tabIndex !== 3) return 'mathml_tabindex';
            return 'ok';
        })()"#,
    );
    assert_eq!(res, "ok");

    // 5. Child realm distinct constructors
    {
        deno_core::scope!(scope, &mut rt);
        let (_child_ctx, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_global = v8::Local::new(scope, child_global_g);
        let main_global = scope.get_current_context().global(scope);
        let k = v8::String::new(scope, "__child").unwrap();
        main_global.set(scope, k.into(), child_global.into());
    }
    assert_eq!(
        eval_str(
            &mut rt,
            r#"(() => {
                for (const n of ['SVGAnimatedString', 'SVGGraphicsElement', 'SVGPathElement',
                                 'SVGSVGElement', 'MathMLElement', 'DOMParser', 'XMLSerializer',
                                 'XMLDocument', 'CDATASection', 'ProcessingInstruction']) {
                    if (typeof __child[n] !== 'function' || __child[n] === globalThis[n])
                        return 'child_mismatch:' + n;
                }
                delete globalThis.__child;
                return 'ok';
            })()"#
        ),
        "ok"
    );

    // 6. 100-graph cyclic GC reclamation (`SVGAnimatedString` <-> `SVGElement`, `DOMParser`, `XMLSerializer`)
    let mut gc_rt = fresh_svg_xml_runtime(false);
    let baseline = {
        deno_core::scope!(scope, &mut gc_rt);
        WebIdlStore::live_count(scope)
    };
    eval_str(
        &mut gc_rt,
        r##"(() => {
            const p = new DOMParser();
            const s = new XMLSerializer();
            for (let i = 0; i < 100; i++) {
                const d = p.parseFromString('<svg xmlns="http://www.w3.org/2000/svg" class="a"><a href="#x"/></svg>', 'image/svg+xml');
                const svg = d.documentElement;
                const a = d.querySelector('a');
                const cn = svg.className;
                const hr = a.href;
                const tr = svg.currentTranslate;
                cn._cycle = svg;
                hr._cycle = a;
                tr._cycle = svg;
                s.serializeToString(d);
            }
        })()"##,
    );
    let after_gc = {
        deno_core::scope!(scope, &mut gc_rt);
        scope.low_memory_notification();
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline,
        "cyclic SVG/XML graphs leaked native states: baseline={baseline}, after_gc={after_gc}"
    );
}
