//! Functional W3C CSSOM & CSSOM View tests covering `CSSStyleDeclaration`,
//! `StyleSheet`, `CSSStyleSheet`, `StyleSheetList`, `CSSRule`, `CSSStyleRule`,
//! `CSSRuleList`, `MediaQueryList`, `MediaQueryListEvent`, `getComputedStyle`,
//! and `matchMedia`.

use crate::eval_async_json;
use chromia::stealth::{chrome_148_macos, pixel_9_pro_chrome_160};

#[tokio::test]
async fn css_style_declaration_inline_and_computed_semantics() {
    let res = eval_async_json(
        r#"<style>
            .parent { color: navy; font-size: 18px; }
            .box { color: blue; background-color: yellow; }
            #target { color: green; width: calc(100px + 50px); }
        </style>"#,
        r#"<div class="parent"><div id="target" class="box" style="margin-top: 8px; opacity: 0.75"></div><span id="child"></span></div>"#,
        None,
        r#"
        const el = document.getElementById('target');
        const child = document.getElementById('child');
        const st = el.style;

        const inlineBefore = {
            isCSD: st instanceof CSSStyleDeclaration,
            sameObj: el.style === st,
            parentRule: st.parentRule,
            len: st.length,
            idx0: st[0],
            item0: st.item(0),
            itemOob: st.item(99),
            spread: [...st],
            marginTop: st.marginTop,
            marginKebab: st['margin-top'],
            opacity: st.opacity,
            bogusType: typeof st.notACssProp,
            thenType: typeof st.then,
            inColor: 'color' in st,
            inWebkit: 'webkitTransform' in st,
            inBogus: 'notACssProp' in st,
        };

        // Mutate inline style via properties, cssFloat, and setProperty(!important + custom var).
        st.backgroundColor = 'coral';
        st.cssFloat = 'left';
        st.setProperty('padding-left', '12px', 'important');
        st.setProperty('--brand-accent', '#123456');
        const attrAfterMut = el.getAttribute('style');
        const impPrio = st.getPropertyPriority('padding-left');
        const customVal = st.getPropertyValue('--brand-accent');
        const customBracket = typeof st['--brand-accent'];
        const removed = st.removeProperty('margin-top');

        // Read computed style & float BEFORE overwriting cssText (tests live inline override + calc()).
        const cs = getComputedStyle(el);
        const childCs = getComputedStyle(child);
        const floatPair = [st.cssFloat, st.float, st.getPropertyValue('float')];
        const csBefore = {
            isCSD: cs instanceof CSSStyleDeclaration,
            color: cs.color,
            bg: cs.backgroundColor,
            widthCalc: cs.width,
            display: cs.display,
            bogus: typeof cs.notACssProp,
            childColor: childCs.color,
            childFont: childCs.fontSize,
        };

        const roErrs = {};
        for (const [k, fn] of [
            ['setProp', () => cs.setProperty('color', 'black')],
            ['removeProp', () => cs.removeProperty('color')],
            ['cssText', () => { cs.cssText = 'color: black'; }],
            ['namedSet', () => { cs.color = 'black'; }],
            ['gcs0', () => getComputedStyle()],
            ['gcsNull', () => getComputedStyle(null)],
        ]) {
            try { fn(); roErrs[k] = 'no-throw'; } catch (e) { roErrs[k] = e.name; }
        }

        // Replacing inline style via cssText updates live computed style & Taffy layout.
        st.cssText = 'width: 240px; height: 60px;';
        const csAfter = {
            bgReverted: cs.backgroundColor,
            widthInline: cs.width,
        };
        const rect = el.getBoundingClientRect();

        return {
            inlineBefore,
            attrAfterMut,
            impPrio,
            customVal,
            customBracket,
            removed,
            floatPair,
            csBefore,
            csAfter,
            roErrs,
            rectWidth: rect.width,
            rectHeight: rect.height,
        };
        "#,
    )
    .await;

    assert_eq!(res["inlineBefore"]["isCSD"], true);
    assert_eq!(res["inlineBefore"]["sameObj"], true);
    assert!(res["inlineBefore"]["parentRule"].is_null());
    assert_eq!(res["inlineBefore"]["len"], 2);
    assert_eq!(res["inlineBefore"]["idx0"], "margin-top");
    assert_eq!(res["inlineBefore"]["item0"], "margin-top");
    assert_eq!(res["inlineBefore"]["itemOob"], "");
    assert_eq!(
        res["inlineBefore"]["spread"],
        serde_json::json!(["margin-top", "opacity"])
    );
    assert_eq!(res["inlineBefore"]["marginTop"], "8px");
    assert_eq!(res["inlineBefore"]["marginKebab"], "8px");
    assert_eq!(res["inlineBefore"]["opacity"], "0.75");
    assert_eq!(res["inlineBefore"]["bogusType"], "undefined");
    assert_eq!(res["inlineBefore"]["thenType"], "undefined");
    assert_eq!(res["inlineBefore"]["inColor"], true);
    assert_eq!(res["inlineBefore"]["inWebkit"], true);
    assert_eq!(res["inlineBefore"]["inBogus"], false);

    assert!(
        res["attrAfterMut"]
            .as_str()
            .unwrap()
            .contains("padding-left: 12px !important;")
    );
    assert_eq!(res["impPrio"], "important");
    assert_eq!(res["customVal"], "#123456");
    assert_eq!(res["customBracket"], "undefined");
    assert_eq!(res["removed"], "8px");
    assert_eq!(
        res["floatPair"],
        serde_json::json!(["left", "left", "left"])
    );

    assert_eq!(res["csBefore"]["isCSD"], true);
    assert_eq!(res["csBefore"]["color"], "green");
    assert_eq!(res["csBefore"]["bg"], "coral");
    assert_eq!(res["csBefore"]["widthCalc"], "150px");
    assert_eq!(res["csBefore"]["display"], "block");
    assert_eq!(res["csBefore"]["bogus"], "undefined");
    assert_eq!(res["csBefore"]["childColor"], "navy");
    assert_eq!(res["csBefore"]["childFont"], "18px");

    assert_eq!(res["csAfter"]["bgReverted"], "yellow");
    assert_eq!(res["csAfter"]["widthInline"], "240px");

    assert_eq!(res["roErrs"]["setProp"], "NoModificationAllowedError");
    assert_eq!(res["roErrs"]["removeProp"], "NoModificationAllowedError");
    assert_eq!(res["roErrs"]["cssText"], "NoModificationAllowedError");
    assert_eq!(res["roErrs"]["namedSet"], "NoModificationAllowedError");
    assert_eq!(res["roErrs"]["gcs0"], "TypeError");
    assert_eq!(res["roErrs"]["gcsNull"], "TypeError");
    assert_eq!(res["rectWidth"], 240.0);
    assert_eq!(res["rectHeight"], 60.0);
}

#[tokio::test]
async fn stylesheets_and_rules_document_and_constructed_semantics() {
    let res = eval_async_json(
        r#"<style>.alpha { color: red; font-size: 14px !important; }</style>"#,
        r#"<div id="d" class="alpha"></div>"#,
        None,
        r#"
        const ssl = document.styleSheets;
        const sheet = ssl[0];
        const rules = sheet.cssRules;
        const r0 = rules[0];

        const docInfo = {
            isSSL: ssl instanceof StyleSheetList,
            sslSame: document.styleSheets === ssl,
            sslLen: ssl.length,
            sslSpreadLen: [...ssl].length,
            sslItem0Same: ssl.item(0) === sheet,
            sslItemOob: ssl.item(5),
            isSheet: sheet instanceof CSSStyleSheet && sheet instanceof StyleSheet,
            sheetType: sheet.type,
            rulesIsList: rules instanceof CSSRuleList,
            rulesSame: sheet.cssRules === rules && sheet.rules === rules,
            rulesSpreadLen: [...rules].length,
            r0IsStyleRule: r0 instanceof CSSStyleRule && r0 instanceof CSSRule,
            r0Type: r0.type,
            r0Sel: r0.selectorText,
            r0ParentSheet: r0.parentStyleSheet === sheet,
            r0StyleSame: r0.style === r0.style,
            r0StyleParentRule: r0.style.parentRule === r0,
            r0Color: r0.style.color,
            r0FontSize: r0.style.fontSize,
            r0FontPrio: r0.style.getPropertyPriority('font-size'),
            r0CssText: r0.cssText,
            mediaSpread: [...sheet.media],
        };

        // Mutating document sheet via insertRule updates live getComputedStyle!
        const insertedIdx = sheet.insertRule('#d { color: purple; }', 1);
        const colorAfterInsert = getComputedStyle(document.getElementById('d')).color;
        sheet.deleteRule(1);
        const colorAfterDelete = getComputedStyle(document.getElementById('d')).color;

        // Constructed CSSStyleSheet: init options, media, insertRule, addRule, replaceSync, replace.
        const cs = new CSSStyleSheet({ baseURL: 'https://example.test/app.css', media: 'screen', disabled: true });
        cs.media.appendMedium('print');
        const mediaAfterAppend = [cs.media.mediaText, cs.media.length, ...cs.media];
        cs.media.deleteMedium('screen');
        const mediaAfterDelete = cs.media.mediaText;
        cs.media = 'all';

        cs.replaceSync('main { display: grid; }');
        const afterReplaceSync = [cs.cssRules.length, cs.cssRules[0].selectorText, cs.cssRules[0].style.display];
        cs.addRule('footer', 'opacity: 0.5');
        const afterAddRule = [cs.cssRules.length, cs.cssRules[1].selectorText, cs.cssRules[1].style.opacity];
        cs.removeRule(1);

        const resolvedSheet = await cs.replace('section { margin-top: 10px; }');
        const afterAsyncReplace = [
            resolvedSheet === cs,
            cs.cssRules.length,
            cs.cssRules[0].selectorText,
            cs.cssRules[0].style.marginTop,
        ];

        const sheetErrs = {};
        try { cs.insertRule('a {}', 99); sheetErrs.oobInsert = 'no-throw'; } catch (e) { sheetErrs.oobInsert = e.name; }
        try { cs.deleteRule(99); sheetErrs.oobDelete = 'no-throw'; } catch (e) { sheetErrs.oobDelete = e.name; }
        try { cs.insertRule('not a valid rule'); sheetErrs.badSyntax = 'no-throw'; } catch (e) { sheetErrs.badSyntax = e.name; }

        return {
            docInfo,
            insertedIdx,
            colorAfterInsert,
            colorAfterDelete,
            constructedHref: cs.href,
            constructedDisabled: cs.disabled,
            mediaAfterAppend,
            mediaAfterDelete,
            mediaPutForwards: cs.media.mediaText,
            afterReplaceSync,
            afterAddRule,
            afterAsyncReplace,
            sheetErrs,
        };
        "#,
    )
    .await;

    assert_eq!(res["docInfo"]["isSSL"], true);
    assert_eq!(res["docInfo"]["sslSame"], true);
    assert_eq!(res["docInfo"]["sslLen"], 1);
    assert_eq!(res["docInfo"]["sslSpreadLen"], 1);
    assert_eq!(res["docInfo"]["sslItem0Same"], true);
    assert!(res["docInfo"]["sslItemOob"].is_null());
    assert_eq!(res["docInfo"]["isSheet"], true);
    assert_eq!(res["docInfo"]["sheetType"], "text/css");
    assert_eq!(res["docInfo"]["rulesIsList"], true);
    assert_eq!(res["docInfo"]["rulesSame"], true);
    assert_eq!(res["docInfo"]["rulesSpreadLen"], 1);
    assert_eq!(res["docInfo"]["r0IsStyleRule"], true);
    assert_eq!(res["docInfo"]["r0Type"], 1);
    assert_eq!(res["docInfo"]["r0Sel"], ".alpha");
    assert_eq!(res["docInfo"]["r0ParentSheet"], true);
    assert_eq!(res["docInfo"]["r0StyleSame"], true);
    assert_eq!(res["docInfo"]["r0StyleParentRule"], true);
    assert_eq!(res["docInfo"]["r0Color"], "red");
    assert_eq!(res["docInfo"]["r0FontSize"], "14px");
    assert_eq!(res["docInfo"]["r0FontPrio"], "important");
    assert_eq!(
        res["docInfo"]["r0CssText"],
        ".alpha { color: red; font-size: 14px !important; }"
    );
    assert_eq!(res["docInfo"]["mediaSpread"], serde_json::json!([]));

    assert_eq!(res["insertedIdx"], 1);
    assert_eq!(res["colorAfterInsert"], "purple");
    assert_eq!(res["colorAfterDelete"], "red");

    assert_eq!(res["constructedHref"], "https://example.test/app.css");
    assert_eq!(res["constructedDisabled"], true);
    assert_eq!(
        res["mediaAfterAppend"],
        serde_json::json!(["screen, print", 2, "screen", "print"])
    );
    assert_eq!(res["mediaAfterDelete"], "print");
    assert_eq!(res["mediaPutForwards"], "all");
    assert_eq!(
        res["afterReplaceSync"],
        serde_json::json!([1, "main", "grid"])
    );
    assert_eq!(res["afterAddRule"], serde_json::json!([2, "footer", "0.5"]));
    assert_eq!(
        res["afterAsyncReplace"],
        serde_json::json!([true, 1, "section", "10px"])
    );
    assert_eq!(res["sheetErrs"]["oobInsert"], "IndexSizeError");
    assert_eq!(res["sheetErrs"]["oobDelete"], "IndexSizeError");
    assert_eq!(res["sheetErrs"]["badSyntax"], "SyntaxError");
}

#[tokio::test]
async fn media_query_list_and_event_profile_driven_semantics() {
    // 1. Desktop macOS Chrome 148 profile: p3 gamut, fine pointer, hover, landscape.
    let mac = eval_async_json(
        "",
        "",
        Some(chrome_148_macos()),
        r#"
        const q = (s) => matchMedia(s).matches;
        const mql = matchMedia('(prefers-color-scheme: light) and (pointer: fine)');
        const events = [];
        mql.onchange = (e) => events.push(['onchange', e instanceof MediaQueryListEvent, e.media, e.matches]);
        const legacy = (e) => events.push(['legacy', e.matches]);
        mql.addListener(legacy);
        mql.dispatchEvent(new MediaQueryListEvent('change', { media: mql.media, matches: true }));
        mql.removeListener(legacy);
        mql.dispatchEvent(new MediaQueryListEvent('change', { media: mql.media, matches: false }));

        return {
            isMQL: mql instanceof MediaQueryList && mql instanceof EventTarget,
            media: mql.media,
            matches: mql.matches,
            p3: q('(color-gamut: p3)'),
            srgb: q('(color-gamut: srgb)'),
            rec2020: q('(color-gamut: rec2020)'),
            hover: q('(hover: hover)'),
            landscape: q('(orientation: landscape)'),
            rangeGt: q('(width >= 800px)'),
            notPrint: q('not print'),
            commaOr: q('print, (hover: hover)'),
            emptyTrue: q(''),
            events,
        };
        "#,
    )
    .await;

    assert_eq!(mac["isMQL"], true);
    assert_eq!(mac["matches"], true);
    assert_eq!(mac["p3"], true);
    assert_eq!(mac["srgb"], true);
    assert_eq!(mac["rec2020"], false);
    assert_eq!(mac["hover"], true);
    assert_eq!(mac["landscape"], true);
    assert_eq!(mac["rangeGt"], true);
    assert_eq!(mac["notPrint"], true);
    assert_eq!(mac["commaOr"], true);
    assert_eq!(mac["emptyTrue"], true);
    assert_eq!(
        mac["events"],
        serde_json::json!([
            [
                "onchange",
                true,
                "(prefers-color-scheme: light) and (pointer: fine)",
                true
            ],
            ["legacy", true],
            [
                "onchange",
                true,
                "(prefers-color-scheme: light) and (pointer: fine)",
                false
            ]
        ])
    );

    // 2. Mobile Android Pixel 9 Pro profile: coarse pointer, no hover, portrait.
    let mob = eval_async_json(
        "",
        "",
        Some(pixel_9_pro_chrome_160()),
        r#"
        return {
            coarse: matchMedia('(pointer: coarse)').matches,
            fine: matchMedia('(pointer: fine)').matches,
            noHover: matchMedia('(hover: none)').matches,
            portrait: matchMedia('(orientation: portrait)').matches,
        };
        "#,
    )
    .await;

    assert_eq!(mob["coarse"], true);
    assert_eq!(mob["fine"], false);
    assert_eq!(mob["noHover"], true);
    assert_eq!(mob["portrait"], true);
}

#[tokio::test]
async fn dynamic_style_media_cascade_and_per_document_isolation() {
    // 1. Desktop macOS Chrome 148 profile: dynamic <style>, @media cascade,
    //    <style media="...">, per-document CSS isolation, and per-document Taffy layout.
    let mac = eval_async_json(
        r#"<style>
            .shared { color: crimson; width: 100px; height: 40px; }
        </style>"#,
        r#"<div id="mainBox" class="shared"></div>"#,
        Some(chrome_148_macos()),
        r#"
        const mainBox = document.getElementById('mainBox');
        const initialMainColor = getComputedStyle(mainBox).color;
        const initialSheetCount = document.styleSheets.length;

        // Dynamically append a <style> containing matching + non-matching @media rules
        const dynStyle = document.createElement('style');
        dynStyle.textContent = `
            @media (prefers-color-scheme: light) and (color-gamut: p3) {
                #mainBox { background-color: seagreen; }
            }
            @media (pointer: coarse) {
                #mainBox { background-color: red; }
            }
            @media not (hover: none) {
                @media (min-width: 500px) {
                    #mainBox { opacity: 0.5; }
                }
            }
            @media (color: 10) {
                #mainBox { z-index: 77; }
            }
        `;
        document.head.appendChild(dynStyle);
        const afterAppendCount = document.styleSheets.length;
        const afterAppendBg = getComputedStyle(mainBox).backgroundColor;
        const afterAppendOpacity = getComputedStyle(mainBox).opacity;
        const afterAppendZ = getComputedStyle(mainBox).zIndex;

        // Non-matching <style media="print"> must NOT apply
        const printStyle = document.createElement('style');
        printStyle.setAttribute('media', 'print');
        printStyle.textContent = `#mainBox { color: black; }`;
        document.head.appendChild(printStyle);
        const colorWithPrintStyle = getComputedStyle(mainBox).color;

        // Removing dynamic <style> cleanly reverts computed style
        dynStyle.remove();
        printStyle.remove();
        const afterRemoveOpacity = getComputedStyle(mainBox).opacity;
        const afterRemoveCount = document.styleSheets.length;

        // Separate Document (same arena model as native iframe HTMLDocument):
        // main doc's `.shared { color: crimson }` MUST NOT bleed into secDoc,
        // and secDoc's `<style>` + `@media` MUST apply ONLY to secDoc + drive real Taffy rects!
        const secDoc = document.implementation.createHTMLDocument('child');
        secDoc.body.innerHTML = `
            <style>
                .shared { width: 220px; height: 80px; }
                @media (hover: hover) and (pointer: fine) {
                    .shared { color: dodgerblue; }
                }
                @media (hover: none) {
                    .shared { color: orange; }
                }
            </style>
            <div id="secBox" class="shared"></div>
        `;
        const secBox = secDoc.getElementById('secBox');
        const secColor = getComputedStyle(secBox).color;
        const secRect = secBox.getBoundingClientRect();
        const secClientRectsLen = secBox.getClientRects().length;
        const secStyleSheetsLen = secDoc.styleSheets.length;
        const secStyleSheetsSame = secDoc.styleSheets === secDoc.styleSheets;
        const secStyleSheetsDistinct = secDoc.styleSheets !== document.styleSheets;
        const secStyleOwnerIsStyle = secDoc.styleSheets[0]?.ownerNode?.tagName === 'STYLE';
        const mainColorUnpolluted = getComputedStyle(mainBox).color;
        const mainRectAfterSec = mainBox.getBoundingClientRect();

        // Native brand check in getComputedStyle survives globalThis.Element deletion
        // while still rejecting non-Elements with TypeError.
        const savedEl = globalThis.Element;
        delete globalThis.Element;
        const colorWithoutGlobalEl = getComputedStyle(secBox).color;
        let plainObjErr = 'no-throw';
        try { getComputedStyle({}); } catch (e) { plainObjErr = e.name; }
        globalThis.Element = savedEl;

        return {
            initialMainColor,
            initialSheetCount,
            afterAppendCount,
            afterAppendBg,
            afterAppendOpacity,
            afterAppendZ,
            colorWithPrintStyle,
            afterRemoveOpacity,
            afterRemoveCount,
            secColor,
            secW: secRect.width,
            secH: secRect.height,
            secOffsetW: secBox.offsetWidth,
            secOffsetH: secBox.offsetHeight,
            secClientRectsLen,
            secStyleSheetsLen,
            secStyleSheetsSame,
            secStyleSheetsDistinct,
            secStyleOwnerIsStyle,
            mainColorUnpolluted,
            mainW: mainRectAfterSec.width,
            mainH: mainRectAfterSec.height,
            colorWithoutGlobalEl,
            plainObjErr,
        };
        "#,
    )
    .await;

    assert_eq!(mac["initialMainColor"], "crimson");
    assert_eq!(mac["initialSheetCount"], 1);
    assert_eq!(mac["afterAppendCount"], 2);
    assert_eq!(mac["afterAppendBg"], "seagreen");
    assert_eq!(mac["afterAppendOpacity"], "0.5");
    assert_eq!(mac["afterAppendZ"], "77");
    assert_eq!(mac["colorWithPrintStyle"], "crimson");
    assert_eq!(mac["afterRemoveOpacity"], "1");
    assert_eq!(mac["afterRemoveCount"], 1);
    assert_eq!(mac["secColor"], "dodgerblue");
    assert_eq!(mac["secW"], 220.0);
    assert_eq!(mac["secH"], 80.0);
    assert_eq!(mac["secOffsetW"], 220);
    assert_eq!(mac["secOffsetH"], 80);
    assert_eq!(mac["secClientRectsLen"], 1);
    assert_eq!(mac["secStyleSheetsLen"], 1);
    assert_eq!(mac["secStyleSheetsSame"], true);
    assert_eq!(mac["secStyleSheetsDistinct"], true);
    assert_eq!(mac["secStyleOwnerIsStyle"], true);
    assert_eq!(mac["mainColorUnpolluted"], "crimson");
    assert_eq!(mac["mainW"], 100.0);
    assert_eq!(mac["mainH"], 40.0);
    assert_eq!(mac["colorWithoutGlobalEl"], "dodgerblue");
    assert_eq!(mac["plainObjErr"], "TypeError");

    // 2. Mobile Pixel 9 Pro profile: coarse/none/portrait @media matches inside secondary doc!
    let mob = eval_async_json(
        "",
        "",
        Some(pixel_9_pro_chrome_160()),
        r#"
        const secDoc = document.implementation.createHTMLDocument('mob');
        secDoc.body.innerHTML = `
            <style>
                @media (pointer: coarse) and (orientation: portrait) {
                    #m { color: magenta; width: 150px; height: 50px; }
                }
                @media (pointer: fine) {
                    #m { color: gray; }
                }
            </style>
            <div id="m"></div>
        `;
        const m = secDoc.getElementById('m');
        const r = m.getBoundingClientRect();
        return {
            color: getComputedStyle(m).color,
            w: r.width,
            h: r.height,
        };
        "#,
    )
    .await;

    assert_eq!(mob["color"], "magenta");
    assert_eq!(mob["w"], 150.0);
    assert_eq!(mob["h"], 50.0);
}

#[tokio::test]
async fn round1_stylesheet_identity_and_unprepopulated_initial_styles() {
    // 1. Finding #1 [P1]: Removing/reordering dynamic `<style>` elements or
    //    inserting a stylesheet into `DomState.stylesheets` must preserve
    //    wrapper identity and never mutate already-captured `CSSStyleSheet`s.
    let res = eval_async_json(
        r#"<style>.init { color: navy; }</style>"#,
        r#"<div id="d" class="init"></div>"#,
        None,
        r#"
        const styleA = document.createElement('style');
        styleA.textContent = '.a { color: red; }';
        const styleB = document.createElement('style');
        styleB.textContent = '.b { color: green; }';
        document.head.appendChild(styleA);
        document.head.appendChild(styleB);

        const sInit = document.styleSheets[0];
        const sA = document.styleSheets[1];
        const sB = document.styleSheets[2];
        const sACssBefore = sA.cssRules[0]?.selectorText;
        const sBCssBefore = sB.cssRules[0]?.selectorText;

        // Mutating sInit via insertRule + triggering innerText (second update_cached_rules)
        // must NOT duplicate the initial `<style>` element.
        sInit.insertRule('#d { background-color: gold; }', 1);
        void document.body.innerText;
        const lenAfterInsertRule = document.styleSheets.length;

        // Remove styleA: document.styleSheets[1] must be exact `sB`, and `sA`
        // must remain completely unmutated (`ownerNode === styleA`, `.a`).
        styleA.remove();
        const afterRemove = {
            len: document.styleSheets.length,
            slot0IsInit: document.styleSheets[0] === sInit,
            slot1IsSB: document.styleSheets[1] === sB,
            slot1NotSA: document.styleSheets[1] !== sA,
            sAOwnerIntact: sA.ownerNode === styleA,
            sARuleIntact: sA.cssRules[0]?.selectorText === '.a',
            sBOwnerIntact: sB.ownerNode === styleB,
            sBRuleIntact: sB.cssRules[0]?.selectorText === '.b',
        };

        // Also test inside a secondary Document (all sheets are StyleNode entries)
        const secDoc = document.implementation.createHTMLDocument('sec');
        const secA = secDoc.createElement('style');
        secA.textContent = '.sa { color: pink; }';
        const secB = secDoc.createElement('style');
        secB.textContent = '.sb { color: cyan; }';
        secDoc.head.appendChild(secA);
        secDoc.head.appendChild(secB);
        const ssA = secDoc.styleSheets[0];
        const ssB = secDoc.styleSheets[1];
        secA.remove();
        const secAfterRemove = {
            len: secDoc.styleSheets.length,
            slot0IsB: secDoc.styleSheets[0] === ssB,
            slot0NotA: secDoc.styleSheets[0] !== ssA,
            ssAOwnerIntact: ssA.ownerNode === secA,
            ssARuleIntact: ssA.cssRules[0]?.selectorText === '.sa',
        };

        return {
            sACssBefore,
            sBCssBefore,
            lenAfterInsertRule,
            afterRemove,
            secAfterRemove,
        };
        "#,
    )
    .await;

    assert_eq!(res["sACssBefore"], ".a");
    assert_eq!(res["sBCssBefore"], ".b");
    assert_eq!(res["lenAfterInsertRule"], 3);
    assert_eq!(res["afterRemove"]["len"], 2);
    assert_eq!(res["afterRemove"]["slot0IsInit"], true);
    assert_eq!(res["afterRemove"]["slot1IsSB"], true);
    assert_eq!(res["afterRemove"]["slot1NotSA"], true);
    assert_eq!(res["afterRemove"]["sAOwnerIntact"], true);
    assert_eq!(res["afterRemove"]["sARuleIntact"], true);
    assert_eq!(res["afterRemove"]["sBOwnerIntact"], true);
    assert_eq!(res["afterRemove"]["sBRuleIntact"], true);
    assert_eq!(res["secAfterRemove"]["len"], 1);
    assert_eq!(res["secAfterRemove"]["slot0IsB"], true);
    assert_eq!(res["secAfterRemove"]["slot0NotA"], true);
    assert_eq!(res["secAfterRemove"]["ssAOwnerIntact"], true);
    assert_eq!(res["secAfterRemove"]["ssARuleIntact"], true);

    // 2. Finding #2 [P1]: `BrowserJsRuntime::new(dom)` without pre-populated
    //    `options.stylesheets` must still resolve initial `<style>` elements
    //    for both `getComputedStyle` and `document.styleSheets`.
    let dom = chromia::html_parser::parse_html(
        r#"<!DOCTYPE html><html><head><style>#raw { color: teal; width: 130px; height: 45px; }</style></head><body><div id="raw"></div></body></html>"#,
    );
    let mut rt = chromia::js_runtime::BrowserJsRuntime::new(dom);
    let raw_out = rt
        .execute_script(
            r#"(() => {
                globalThis.__capturedRawSheet = document.styleSheets[0];
                return JSON.stringify({
                    color: getComputedStyle(document.getElementById('raw')).color,
                    sheetCount: document.styleSheets.length,
                    ruleSel: globalThis.__capturedRawSheet?.cssRules[0]?.selectorText ?? null,
                    rectW: document.getElementById('raw').getBoundingClientRect().width,
                });
            })()"#,
            None,
        )
        .expect("eval on BrowserJsRuntime::new");
    let raw_json: serde_json::Value = serde_json::from_str(&raw_out).unwrap();
    assert_eq!(raw_json["color"], "teal");
    assert_eq!(raw_json["sheetCount"], 1);
    assert_eq!(raw_json["ruleSel"], "#raw");
    assert_eq!(raw_json["rectW"], 130.0);

    // Shifting dynamic `<style>` indices by appending to `DomState.stylesheets`
    // (as dynamic `<link rel="stylesheet">` loading does) must preserve the
    // captured `<style>` wrapper's identity at index 1 without mutating it.
    {
        let op_state = rt.inner().op_state();
        let mut borrowed = op_state.borrow_mut();
        let ds = borrowed.borrow_mut::<chromia::js_runtime::state::DomState>();
        ds.stylesheets
            .push(".dynlink { color: orange; }".to_string());
        ds.cached_rules.clear();
        ds.doc_rules_cache.clear();
        ds.layout_engine.mark_dirty();
    }
    let shifted_out = rt
        .execute_script(
            r#"JSON.stringify({
                len: document.styleSheets.length,
                slot0Sel: document.styleSheets[0]?.cssRules[0]?.selectorText ?? null,
                slot0NotCaptured: document.styleSheets[0] !== globalThis.__capturedRawSheet,
                slot1IsCaptured: document.styleSheets[1] === globalThis.__capturedRawSheet,
                capturedRuleIntact: globalThis.__capturedRawSheet?.cssRules[0]?.selectorText === '#raw',
            })"#,
            None,
        )
        .expect("eval after stylesheet shift");
    let shifted_json: serde_json::Value = serde_json::from_str(&shifted_out).unwrap();
    assert_eq!(shifted_json["len"], 2);
    assert_eq!(shifted_json["slot0Sel"], ".dynlink");
    assert_eq!(shifted_json["slot0NotCaptured"], true);
    assert_eq!(shifted_json["slot1IsCaptured"], true);
    assert_eq!(shifted_json["capturedRuleIntact"], true);
}
