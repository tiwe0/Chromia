//! Offline regression suite for Chrome 160 CSS / CSSOM / `matchMedia` /
//! `getComputedStyle` parity (Slice 3):
//! - Full `window.CSS` namespace (`registerProperty`, `escape`, `supports`,
//!   all 64 Typed OM unit factories, `highlights`, `paintWorklet`)
//! - CSSOM `@layer` (`CSSLayerBlockRule` / `CSSLayerStatementRule`) &
//!   `@property` (`CSSPropertyRule`) rules + `document.adoptedStyleSheets`
//! - `matchMedia` `dppx` resolution & W3C MQ4 cumulative `color-gamut`
//! - `getComputedStyle` full Blink 456-property enumeration & CSS System Color
//!   `rgb(...)`/`rgba(...)` resolution
//! - Warm-reuse isolation (`reset_for_reuse`) across all new CSSOM state.

use chromia::Page;
use chromia::stealth::{StealthProfile, chrome_148_linux, chrome_148_macos};
use std::time::Duration;

async fn eval_json(
    head: &str,
    body: &str,
    profile: Option<StealthProfile>,
    script: &str,
) -> serde_json::Value {
    let html = format!("<!doctype html><html><head>{head}</head><body>{body}</body></html>");
    let mut page = Page::from_html_with_url(&html, "https://example.test/", profile)
        .await
        .expect("Page::from_html_with_url");
    let wrapped = format!(
        "(async () => {{ {script} }})().then(\
            r => {{ globalThis.__res = JSON.stringify(r); }},\
            e => {{ globalThis.__res = JSON.stringify({{ __err: String(e && e.stack || e) }}); }}\
        );"
    );
    page.evaluate(&wrapped).expect("evaluate script");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(100))
            .await;
        if matches!(
            page.evaluate("globalThis.__res !== undefined").as_deref(),
            Ok("true")
        ) || std::time::Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let raw = page.evaluate("globalThis.__res").expect("read __res");
    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap_or_else(|e| {
        panic!("invalid JSON from JS: {e}\nraw={raw}");
    });
    if let Some(err) = parsed.get("__err") {
        panic!("JS threw error: {err}");
    }
    parsed
}

#[tokio::test]
async fn css_namespace_register_property_escape_supports_typed_om() {
    let res = eval_json(
        "",
        r#"<div id="parent"><div id="child"></div></div><div id="sibling"></div>"#,
        Some(chrome_148_macos()),
        r#"
        const ownKeys = Object.getOwnPropertyNames(CSS).sort();

        // 1. CSS.registerProperty: non-inherited, inherited, universal, and spec errors.
        CSS.registerProperty({
            name: '--brand-color',
            syntax: '<color>',
            inherits: false,
            initialValue: 'rgb(10, 20, 30)',
        });
        CSS.registerProperty({
            name: '--accent-gap',
            syntax: '<length>',
            inherits: true,
            initialValue: '12px',
        });
        CSS.registerProperty({
            name: '--any-var',
            syntax: '*',
            inherits: false,
        });

        const parent = document.getElementById('parent');
        const child = document.getElementById('child');
        const sibling = document.getElementById('sibling');
        parent.style.setProperty('--brand-color', 'rgb(99, 0, 0)');
        parent.style.setProperty('--accent-gap', '24px');

        const regProps = {
            parentBrand: getComputedStyle(parent).getPropertyValue('--brand-color'),
            childBrand: getComputedStyle(child).getPropertyValue('--brand-color'),
            parentGap: getComputedStyle(parent).getPropertyValue('--accent-gap'),
            childGap: getComputedStyle(child).getPropertyValue('--accent-gap'),
            siblingGap: getComputedStyle(sibling).getPropertyValue('--accent-gap'),
        };

        const regErrs = {};
        for (const [label, fn] of [
            ['badName', () => CSS.registerProperty({ name: 'color', syntax: '<color>', inherits: false, initialValue: 'red' })],
            ['emptyDashes', () => CSS.registerProperty({ name: '--', syntax: '*', inherits: false })],
            ['badSyntax', () => CSS.registerProperty({ name: '--bad-syn', syntax: '<not-a-type>', inherits: false, initialValue: '1' })],
            ['missingInit', () => CSS.registerProperty({ name: '--no-init', syntax: '<color>', inherits: false })],
            ['missingInherits', () => CSS.registerProperty({ name: '--no-inh', syntax: '*' })],
            ['duplicate', () => CSS.registerProperty({ name: '--brand-color', syntax: '<color>', inherits: false, initialValue: 'blue' })],
        ]) {
            try { fn(); regErrs[label] = 'no-throw'; } catch (e) { regErrs[label] = e.name; }
        }

        // 2. CSS.escape (W3C CSSOM §2.1).
        const escapes = {
            empty: CSS.escape(''),
            singleDash: CSS.escape('-'),
            doubleDash: CSS.escape('--'),
            leadDigit: CSS.escape('1a'),
            dashDigit: CSS.escape('-1a'),
            punct: CSS.escape('foo.bar#baz[x=1]'),
            nul: CSS.escape('\0'),
            ctrl: CSS.escape('\x01x'),
            unicode: CSS.escape('日本語'),
        };

        // 3. Real CSS.supports (1-arg & 2-arg, rejecting bogus props/values).
        const supports = {
            grid2: CSS.supports('display', 'grid'),
            bogusVal2: CSS.supports('display', 'nonsense'),
            bogusProp2: CSS.supports('not-a-real-prop', 'bogus-xyz'),
            bogusCond1: CSS.supports('not-a-real-prop: bogus-xyz'),
            bogusColor: CSS.supports('color', 'not-a-color-xyz'),
            bogusWidth: CSS.supports('width', '99bogus'),
            customProp: CSS.supports('--custom-token', 'anything 123'),
            oklch: CSS.supports('color: oklch(0.7 0.15 180)'),
            colorMix: CSS.supports('color: color-mix(in oklab, red 50%, blue)'),
            lightDark: CSS.supports('color: light-dark(white, black)'),
            lh: CSS.supports('min-height: 1lh'),
            containerType: CSS.supports('container-type: inline-size'),
            anchorName: CSS.supports('anchor-name: --a'),
            textWrap: CSS.supports('text-wrap: balance'),
            comboAndNot: CSS.supports('(display: grid) and (not (display: nonsense))'),
            comboOr: CSS.supports('(display: nonsense) or (position: sticky)'),
            negatedTrue: CSS.supports('not (display: grid)'),
            mixedInvalid: CSS.supports('(display: grid) and (display: flex) or (display: block)'),
            selHas: CSS.supports('selector(:has(*))'),
            selWhere: CSS.supports('selector(:where(div, span))'),
            selBad: CSS.supports('selector(:::bad)'),
            selCommaBad: CSS.supports('selector(div, span)'),
            fontTech: CSS.supports('font-tech(color-COLRv1)'),
            fontFormat: CSS.supports('font-format(woff2)'),
            fontFormatBad: CSS.supports('font-format(bogus)'),
            nonAsciiShort: CSS.supports('a中'),
            nonAsciiLong: CSS.supports('a中文中文'),
            quotedBangContent: CSS.supports('content', '"hello!"'),
            quotedBangCustom: CSS.supports('--msg', '"ok!"'),
            validImportant: CSS.supports('display', 'grid !important'),
            invalidBang: CSS.supports('display', 'grid !bogus'),
        };

        // 4. Typed OM unit factories (`CSSUnitValue`).
        const px = CSS.px(16);
        const pxBefore = [px instanceof CSSUnitValue, px instanceof CSSNumericValue, px instanceof CSSStyleValue, px.value, px.unit, px.toString()];
        px.value = 24;
        const pxAfter = px.toString();
        const units = {
            pxBefore,
            pxAfter,
            pct: [CSS.percent(50).unit, CSS.percent(50).toString()],
            num: [CSS.number(1.5).unit, CSS.number(1.5).toString()],
            q: [CSS.Q(10).unit, CSS.Q(10).toString()],
            hz: [CSS.Hz(440).unit, CSS.Hz(440).toString()],
            khz: [CSS.kHz(2).unit, CSS.kHz(2).toString()],
            x: [CSS.x(2).unit, CSS.x(2).toString()],
            cqw: [CSS.cqw(50).unit, CSS.cqw(50).toString()],
            lh: [CSS.lh(1.5).unit, CSS.lh(1.5).toString()],
            fr: [CSS.fr(2).unit, CSS.fr(2).toString()],
        };
        let nonFiniteErr = 'no-throw';
        try { CSS.px(NaN); } catch (e) { nonFiniteErr = e.name; }

        // 5. CSS.highlights & CSS.paintWorklet.
        const hl = CSS.highlights;
        const hlSame = CSS.highlights === hl;
        const hlInst = hl instanceof HighlightRegistry;
        const marker = { kind: 'hl' };
        hl.set('search', marker);
        const hlOps = {
            same: hlSame,
            inst: hlInst,
            sizeAfterSet: hl.size,
            has: hl.has('search'),
            getMatch: hl.get('search') === marker,
            entries: [...hl].map(([k]) => k),
            deleted: hl.delete('search'),
            sizeAfterDel: hl.size,
        };
        const pwSame = CSS.paintWorklet === CSS.paintWorklet;
        const pwInst = CSS.paintWorklet instanceof Worklet;
        await CSS.paintWorklet.addModule('paint-box.js');

        return {
            ownKeyCount: ownKeys.length,
            hasAllCore: ['escape', 'highlights', 'paintWorklet', 'registerProperty', 'supports', 'px', 'percent', 'number', 'cqw', 'dvh', 'lh', 'Hz', 'Q', 'dppx', 'x', 'fr'].every(k => ownKeys.includes(k)),
            regProps,
            regErrs,
            escapes,
            supports,
            units,
            nonFiniteErr,
            hlOps,
            pwSame,
            pwInst,
        };
        "#,
    )
    .await;

    assert_eq!(res["ownKeyCount"], 69);
    assert_eq!(res["hasAllCore"], true);

    assert_eq!(res["regProps"]["parentBrand"], "rgb(99, 0, 0)");
    assert_eq!(res["regProps"]["childBrand"], "rgb(10, 20, 30)");
    assert_eq!(res["regProps"]["parentGap"], "24px");
    assert_eq!(res["regProps"]["childGap"], "24px");
    assert_eq!(res["regProps"]["siblingGap"], "12px");

    assert_eq!(res["regErrs"]["badName"], "SyntaxError");
    assert_eq!(res["regErrs"]["emptyDashes"], "SyntaxError");
    assert_eq!(res["regErrs"]["badSyntax"], "SyntaxError");
    assert_eq!(res["regErrs"]["missingInit"], "SyntaxError");
    assert_eq!(res["regErrs"]["missingInherits"], "TypeError");
    assert_eq!(res["regErrs"]["duplicate"], "InvalidModificationError");

    assert_eq!(res["escapes"]["empty"], "");
    assert_eq!(res["escapes"]["singleDash"], "\\-");
    assert_eq!(res["escapes"]["doubleDash"], "--");
    assert_eq!(res["escapes"]["leadDigit"], "\\31 a");
    assert_eq!(res["escapes"]["dashDigit"], "-\\31 a");
    assert_eq!(res["escapes"]["punct"], "foo\\.bar\\#baz\\[x\\=1\\]");
    assert_eq!(res["escapes"]["nul"], "\u{FFFD}");
    assert_eq!(res["escapes"]["ctrl"], "\\1 x");
    assert_eq!(res["escapes"]["unicode"], "日本語");

    assert_eq!(res["supports"]["grid2"], true);
    assert_eq!(res["supports"]["bogusVal2"], false);
    assert_eq!(res["supports"]["bogusProp2"], false);
    assert_eq!(res["supports"]["bogusCond1"], false);
    assert_eq!(res["supports"]["bogusColor"], false);
    assert_eq!(res["supports"]["bogusWidth"], false);
    assert_eq!(res["supports"]["customProp"], true);
    assert_eq!(res["supports"]["oklch"], true);
    assert_eq!(res["supports"]["colorMix"], true);
    assert_eq!(res["supports"]["lightDark"], true);
    assert_eq!(res["supports"]["lh"], true);
    assert_eq!(res["supports"]["containerType"], true);
    assert_eq!(res["supports"]["anchorName"], true);
    assert_eq!(res["supports"]["textWrap"], true);
    assert_eq!(res["supports"]["comboAndNot"], true);
    assert_eq!(res["supports"]["comboOr"], true);
    assert_eq!(res["supports"]["negatedTrue"], false);
    assert_eq!(res["supports"]["mixedInvalid"], false);
    assert_eq!(res["supports"]["selHas"], true);
    assert_eq!(res["supports"]["selWhere"], true);
    assert_eq!(res["supports"]["selBad"], false);
    assert_eq!(res["supports"]["selCommaBad"], false);
    assert_eq!(res["supports"]["fontTech"], true);
    assert_eq!(res["supports"]["fontFormat"], true);
    assert_eq!(res["supports"]["fontFormatBad"], false);
    assert_eq!(res["supports"]["nonAsciiShort"], false);
    assert_eq!(res["supports"]["nonAsciiLong"], false);
    assert_eq!(res["supports"]["quotedBangContent"], true);
    assert_eq!(res["supports"]["quotedBangCustom"], true);
    assert_eq!(res["supports"]["validImportant"], true);
    assert_eq!(res["supports"]["invalidBang"], false);

    assert_eq!(
        res["units"]["pxBefore"],
        serde_json::json!([true, true, true, 16, "px", "16px"])
    );
    assert_eq!(res["units"]["pxAfter"], "24px");
    assert_eq!(res["units"]["pct"], serde_json::json!(["percent", "50%"]));
    assert_eq!(res["units"]["num"], serde_json::json!(["number", "1.5"]));
    assert_eq!(res["units"]["q"], serde_json::json!(["q", "10q"]));
    assert_eq!(res["units"]["hz"], serde_json::json!(["hz", "440hz"]));
    assert_eq!(res["units"]["khz"], serde_json::json!(["khz", "2khz"]));
    assert_eq!(res["units"]["x"], serde_json::json!(["dppx", "2dppx"]));
    assert_eq!(res["units"]["cqw"], serde_json::json!(["cqw", "50cqw"]));
    assert_eq!(res["units"]["lh"], serde_json::json!(["lh", "1.5lh"]));
    assert_eq!(res["units"]["fr"], serde_json::json!(["fr", "2fr"]));
    assert_eq!(res["nonFiniteErr"], "TypeError");

    assert_eq!(res["hlOps"]["same"], true);
    assert_eq!(res["hlOps"]["inst"], true);
    assert_eq!(res["hlOps"]["sizeAfterSet"], 1);
    assert_eq!(res["hlOps"]["has"], true);
    assert_eq!(res["hlOps"]["getMatch"], true);
    assert_eq!(res["hlOps"]["entries"], serde_json::json!(["search"]));
    assert_eq!(res["hlOps"]["deleted"], true);
    assert_eq!(res["hlOps"]["sizeAfterDel"], 0);
    assert_eq!(res["pwSame"], true);
    assert_eq!(res["pwInst"], true);
}

#[tokio::test]
async fn cssom_layer_property_rules_and_adopted_stylesheets() {
    let res = eval_json(
        r#"<style>
            @layer reset, base, utilities;
            @layer base {
                .box { color: rgb(1, 2, 3); }
            }
            @layer {
                .anon { opacity: 0.5; }
            }
            @property --theme-bg {
                syntax: "<color>";
                inherits: false;
                initial-value: rgb(12, 34, 56);
            }
            @property --theme-pad {
                syntax: "<length>";
                inherits: true;
                initial-value: 8px;
            }
            .adopted-target { color: rgb(100, 100, 100); }
        </style>"#,
        r#"<div id="p"><div id="c" class="box"></div></div><div id="sib"></div><div id="target" class="adopted-target"></div>"#,
        Some(chrome_148_macos()),
        r#"
        const sheet = document.styleSheets[0];
        const rules = sheet.cssRules;
        const r0 = rules[0];
        const r1 = rules[1];
        const r2 = rules[2];
        const r3 = rules[3];
        const r4 = rules[4];

        const layerStmt = {
            inst: r0 instanceof CSSLayerStatementRule && r0 instanceof CSSRule,
            type: r0.type,
            nameList: [...r0.nameList],
            frozen: Object.isFrozen(r0.nameList),
            cssText: r0.cssText,
        };

        const layerBlockBefore = {
            inst: r1 instanceof CSSLayerBlockRule && r1 instanceof CSSGroupingRule && r1 instanceof CSSRule,
            type: r1.type,
            name: r1.name,
            len: r1.cssRules.length,
            childSel: r1.cssRules[0].selectorText,
            parentRuleMatch: r1.cssRules[0].parentRule === r1,
            parentSheetMatch: r1.cssRules[0].parentStyleSheet === sheet,
            cssText: r1.cssText,
        };
        r1.insertRule('.added { display: flex; }', 1);
        const layerLenAfterInsert = r1.cssRules.length;
        r1.deleteRule(1);
        const layerLenAfterDelete = r1.cssRules.length;

        const anonLayerName = r2.name;

        const propRule = {
            inst: r3 instanceof CSSPropertyRule && r3 instanceof CSSRule,
            type: r3.type,
            name: r3.name,
            syntax: r3.syntax,
            inherits: r3.inherits,
            initialValue: r3.initialValue,
            cssText: r3.cssText,
        };

        // @property integrates with getComputedStyle inheritance + initial-value.
        const p = document.getElementById('p');
        const c = document.getElementById('c');
        const sib = document.getElementById('sib');
        p.style.setProperty('--theme-bg', 'rgb(200, 0, 0)');
        p.style.setProperty('--theme-pad', '20px');
        const atPropComputed = {
            parentBg: getComputedStyle(p).getPropertyValue('--theme-bg'),
            childBg: getComputedStyle(c).getPropertyValue('--theme-bg'),
            childPad: getComputedStyle(c).getPropertyValue('--theme-pad'),
            sibPad: getComputedStyle(sib).getPropertyValue('--theme-pad'),
            boxColor: getComputedStyle(c).color,
        };

        // document.adoptedStyleSheets validation & live cascade integration.
        const target = document.getElementById('target');
        const initialAdopted = Array.isArray(document.adoptedStyleSheets) && document.adoptedStyleSheets.length === 0;
        const colorBeforeAdopt = getComputedStyle(target).color;

        const badErrs = {};
        for (const [k, fn] of [
            ['notArray', () => { document.adoptedStyleSheets = 123; }],
            ['notSheet', () => { document.adoptedStyleSheets = [{}]; }],
        ]) {
            try { fn(); badErrs[k] = 'no-throw'; } catch (e) { badErrs[k] = e.name; }
        }

        const s1 = new CSSStyleSheet();
        s1.replaceSync(`
            .adopted-target { color: rgb(7, 8, 9); font-size: 22px; }
            @property --adopted-tok { syntax: "<length>"; inherits: false; initial-value: 14px; }
        `);
        document.adoptedStyleSheets = [s1];
        const afterAdopt = {
            len: document.adoptedStyleSheets.length,
            color: getComputedStyle(target).color,
            fontSize: getComputedStyle(target).fontSize,
            adoptedTok: getComputedStyle(target).getPropertyValue('--adopted-tok'),
        };

        s1.replaceSync('.adopted-target { color: rgb(90, 80, 70); }');
        const afterReplaceSync = getComputedStyle(target).color;

        s1.disabled = true;
        const whileDisabled = getComputedStyle(target).color;
        s1.disabled = false;
        const afterReenable = getComputedStyle(target).color;

        const s2 = new CSSStyleSheet();
        s2.replaceSync('.adopted-target { opacity: 0.25; }');
        document.adoptedStyleSheets.push(s2);
        const afterPush = [document.adoptedStyleSheets.length, getComputedStyle(target).opacity];

        const secDoc = new Document();
        const secDocIsolated = Array.isArray(secDoc.adoptedStyleSheets) && secDoc.adoptedStyleSheets.length === 0;

        return {
            ruleCount: rules.length,
            layerStmt,
            layerBlockBefore,
            layerLenAfterInsert,
            layerLenAfterDelete,
            anonLayerName,
            propRule,
            prop4Inherits: r4.inherits,
            atPropComputed,
            initialAdopted,
            colorBeforeAdopt,
            badErrs,
            afterAdopt,
            afterReplaceSync,
            whileDisabled,
            afterReenable,
            afterPush,
            secDocIsolated,
        };
        "#,
    )
    .await;

    assert_eq!(res["ruleCount"], 6);
    assert_eq!(res["layerStmt"]["inst"], true);
    assert_eq!(res["layerStmt"]["type"], 0);
    assert_eq!(
        res["layerStmt"]["nameList"],
        serde_json::json!(["reset", "base", "utilities"])
    );
    assert_eq!(res["layerStmt"]["frozen"], true);
    assert_eq!(
        res["layerStmt"]["cssText"],
        "@layer reset, base, utilities;"
    );

    assert_eq!(res["layerBlockBefore"]["inst"], true);
    assert_eq!(res["layerBlockBefore"]["type"], 0);
    assert_eq!(res["layerBlockBefore"]["name"], "base");
    assert_eq!(res["layerBlockBefore"]["len"], 1);
    assert_eq!(res["layerBlockBefore"]["childSel"], ".box");
    assert_eq!(res["layerBlockBefore"]["parentRuleMatch"], true);
    assert_eq!(res["layerBlockBefore"]["parentSheetMatch"], true);
    assert_eq!(
        res["layerBlockBefore"]["cssText"],
        "@layer base {\n  .box { color: rgb(1, 2, 3); }\n}"
    );
    assert_eq!(res["layerLenAfterInsert"], 2);
    assert_eq!(res["layerLenAfterDelete"], 1);
    assert_eq!(res["anonLayerName"], "");

    assert_eq!(res["propRule"]["inst"], true);
    assert_eq!(res["propRule"]["type"], 0);
    assert_eq!(res["propRule"]["name"], "--theme-bg");
    assert_eq!(res["propRule"]["syntax"], "<color>");
    assert_eq!(res["propRule"]["inherits"], false);
    assert_eq!(res["propRule"]["initialValue"], "rgb(12, 34, 56)");
    assert_eq!(
        res["propRule"]["cssText"],
        r#"@property --theme-bg { syntax: "<color>"; inherits: false; initial-value: rgb(12, 34, 56); }"#
    );
    assert_eq!(res["prop4Inherits"], true);

    assert_eq!(res["atPropComputed"]["parentBg"], "rgb(200, 0, 0)");
    assert_eq!(res["atPropComputed"]["childBg"], "rgb(12, 34, 56)");
    assert_eq!(res["atPropComputed"]["childPad"], "20px");
    assert_eq!(res["atPropComputed"]["sibPad"], "8px");
    assert_eq!(res["atPropComputed"]["boxColor"], "rgb(1, 2, 3)");

    assert_eq!(res["initialAdopted"], true);
    assert_eq!(res["colorBeforeAdopt"], "rgb(100, 100, 100)");
    assert_eq!(res["badErrs"]["notArray"], "TypeError");
    assert_eq!(res["badErrs"]["notSheet"], "TypeError");
    assert_eq!(res["afterAdopt"]["len"], 1);
    assert_eq!(res["afterAdopt"]["color"], "rgb(7, 8, 9)");
    assert_eq!(res["afterAdopt"]["fontSize"], "22px");
    assert_eq!(res["afterAdopt"]["adoptedTok"], "14px");
    assert_eq!(res["afterReplaceSync"], "rgb(90, 80, 70)");
    assert_eq!(res["whileDisabled"], "rgb(100, 100, 100)");
    assert_eq!(res["afterReenable"], "rgb(90, 80, 70)");
    assert_eq!(res["afterPush"], serde_json::json!([2, "0.25"]));
    assert_eq!(res["secDocIsolated"], true);
}

#[tokio::test]
async fn match_media_dppx_and_cumulative_color_gamut() {
    let query_script = r#"
        const q = (s) => matchMedia(s).matches;
        return {
            min2dppx: q('(min-resolution: 2dppx)'),
            eq2dppx: q('(resolution: 2dppx)'),
            max2dppx: q('(max-resolution: 2dppx)'),
            min3dppx: q('(min-resolution: 3dppx)'),
            eq1dppx: q('(resolution: 1dppx)'),
            min2x: q('(min-resolution: 2x)'),
            min192dpi: q('(min-resolution: 192dpi)'),
            minWidth800: q('(min-width: 800px)'),
            srgb: q('(color-gamut: srgb)'),
            p3: q('(color-gamut: p3)'),
            rec2020: q('(color-gamut: rec2020)'),
        };
    "#;

    // 1. macOS Retina: dpr=2.0, color_gamut="p3" (satisfies p3 & srgb, not rec2020).
    let mac = eval_json("", "", Some(chrome_148_macos()), query_script).await;
    assert_eq!(mac["min2dppx"], true);
    assert_eq!(mac["eq2dppx"], true);
    assert_eq!(mac["max2dppx"], true);
    assert_eq!(mac["min3dppx"], false);
    assert_eq!(mac["eq1dppx"], false);
    assert_eq!(mac["min2x"], true);
    assert_eq!(mac["min192dpi"], true);
    assert_eq!(mac["minWidth800"], true);
    assert_eq!(mac["srgb"], true);
    assert_eq!(mac["p3"], true);
    assert_eq!(mac["rec2020"], false);

    // 2. Linux desktop: dpr=1.0, color_gamut="srgb" (satisfies srgb only).
    let linux = eval_json("", "", Some(chrome_148_linux()), query_script).await;
    assert_eq!(linux["min2dppx"], false);
    assert_eq!(linux["eq2dppx"], false);
    assert_eq!(linux["max2dppx"], true);
    assert_eq!(linux["eq1dppx"], true);
    assert_eq!(linux["minWidth800"], true);
    assert_eq!(linux["srgb"], true);
    assert_eq!(linux["p3"], false);
    assert_eq!(linux["rec2020"], false);

    // 3. Wide-gamut rec2020 + 3dppx display satisfies srgb, p3, and rec2020.
    let mut hdr = chrome_148_macos();
    hdr.device_pixel_ratio = 3.0;
    hdr.color_gamut = "rec2020".to_string();
    let rec = eval_json("", "", Some(hdr), query_script).await;
    assert_eq!(rec["min3dppx"], true);
    assert_eq!(rec["srgb"], true);
    assert_eq!(rec["p3"], true);
    assert_eq!(rec["rec2020"], true);
}

#[tokio::test]
async fn get_computed_style_blink_enumeration_and_system_colors() {
    let res = eval_json(
        "",
        r#"<div id="el" style="--local-tok: 42px; color: red;"></div><div id="sys"></div>"#,
        Some(chrome_148_macos()),
        r#"
        const el = document.getElementById('el');
        const cs = getComputedStyle(el);
        const all = [...cs];
        const uniqueCount = new Set(all).size;
        const invalidCs = getComputedStyle(el, '::invalid-pseudo');

        const sysEl = document.getElementById('sys');
        const sysNames = [
            'ActiveBorder',
            'ButtonFace',
            'Canvas',
            'CanvasText',
            'Field',
            'FieldText',
            'GrayText',
            'Highlight',
            'HighlightText',
            'LinkText',
            'Mark',
            'Menu',
            'SelectedItem',
            'VisitedText',
            'Window',
            'buttonface',
        ];
        const sysResolved = {};
        for (const kw of sysNames) {
            sysEl.style.backgroundColor = kw;
            sysResolved[kw] = getComputedStyle(sysEl).backgroundColor;
        }
        sysEl.style.color = 'LinkText';
        const sysColorProp = getComputedStyle(sysEl).color;

        return {
            len: cs.length,
            spreadLen: all.length,
            uniqueCount,
            idx0: cs[0],
            item0: cs.item(0),
            idx419: cs[419],
            idx455: cs[455],
            hasLocalCustom: all.includes('--local-tok'),
            hasDisplay: all.includes('display'),
            hasWebkitSmooth: all.includes('-webkit-font-smoothing'),
            invalidLen: invalidCs.length,
            invalidSpreadLen: [...invalidCs].length,
            namedColorPreserved: cs.color,
            sysResolved,
            sysColorProp,
        };
        "#,
    )
    .await;

    assert_eq!(res["len"], 457);
    assert_eq!(res["spreadLen"], 457);
    assert_eq!(res["uniqueCount"], 457);
    assert_eq!(res["idx0"], "accent-color");
    assert_eq!(res["item0"], "accent-color");
    assert_eq!(res["idx419"], "zoom");
    assert_eq!(res["idx455"], "-webkit-writing-mode");
    assert_eq!(res["hasLocalCustom"], true);
    assert_eq!(res["hasDisplay"], true);
    assert_eq!(res["hasWebkitSmooth"], true);
    assert_eq!(res["invalidLen"], 0);
    assert_eq!(res["invalidSpreadLen"], 0);
    assert_eq!(res["namedColorPreserved"], "red");
    assert_eq!(res["sysColorProp"], "rgb(0, 0, 238)");

    let sys = res["sysResolved"].as_object().unwrap();
    for (kw, val) in sys {
        let s = val.as_str().unwrap_or("");
        assert!(
            s.starts_with("rgb(") || s.starts_with("rgba("),
            "system color {kw} did not resolve to rgb/rgba: {s}"
        );
    }
    assert_eq!(sys["ButtonFace"], "rgb(239, 239, 239)");
    assert_eq!(sys["buttonface"], "rgb(239, 239, 239)");
    assert_eq!(sys["Canvas"], "rgb(255, 255, 255)");
    assert_eq!(sys["CanvasText"], "rgb(0, 0, 0)");
    assert_eq!(sys["Highlight"], "rgba(0, 65, 198, 0.8)");
    assert_eq!(sys["LinkText"], "rgb(0, 0, 238)");
    assert_eq!(sys["VisitedText"], "rgb(85, 26, 139)");
    assert_eq!(sys["Mark"], "rgb(255, 255, 0)");
}

#[tokio::test]
async fn warm_reuse_resets_css_registered_properties_highlights_and_adopted_sheets() {
    let mut page = Page::from_html(
        "<!doctype html><html><body><div id='x'>hi</div></body></html>",
        Some(chrome_148_macos()),
    )
    .await
    .expect("Page::from_html");

    let before = page
        .evaluate(
            r#"(() => {
                CSS.registerProperty({
                    name: '--warm-tok',
                    syntax: '<color>',
                    inherits: false,
                    initialValue: 'rgb(1, 2, 3)',
                });
                CSS.highlights.set('h1', { r: 1 });
                CSS.customLeak = 123;
                const s = new CSSStyleSheet();
                s.replaceSync('#x { color: rgb(44, 55, 66); }');
                document.adoptedStyleSheets = [s];
                const el = document.getElementById('x');
                return JSON.stringify({
                    tok: getComputedStyle(el).getPropertyValue('--warm-tok'),
                    col: getComputedStyle(el).color,
                    hlSize: CSS.highlights.size,
                    adoptedLen: document.adoptedStyleSheets.length,
                });
            })()"#,
        )
        .expect("eval before reuse");
    let before_json: serde_json::Value = serde_json::from_str(&before).unwrap();
    assert_eq!(before_json["tok"], "rgb(1, 2, 3)");
    assert_eq!(before_json["col"], "rgb(44, 55, 66)");
    assert_eq!(before_json["hlSize"], 1);
    assert_eq!(before_json["adoptedLen"], 1);

    page.reset_for_reuse();
    page.reload_html(
        "<!doctype html><html><body><div id='x'>fresh</div></body></html>",
        "https://example.test/",
    );

    let after = page
        .evaluate(
            r#"(() => {
                const el = document.getElementById('x');
                const tokBeforeRereg = getComputedStyle(el).getPropertyValue('--warm-tok');
                // Must allow re-registering the same property name after reset!
                CSS.registerProperty({
                    name: '--warm-tok',
                    syntax: '<color>',
                    inherits: false,
                    initialValue: 'rgb(9, 8, 7)',
                });
                return JSON.stringify({
                    tokBeforeRereg,
                    tokAfterRereg: getComputedStyle(el).getPropertyValue('--warm-tok'),
                    col: getComputedStyle(el).color,
                    hlSize: CSS.highlights.size,
                    adoptedLen: document.adoptedStyleSheets.length,
                    leakGone: CSS.customLeak === undefined,
                });
            })()"#,
        )
        .expect("eval after reuse");
    let after_json: serde_json::Value = serde_json::from_str(&after).unwrap();
    assert_eq!(after_json["tokBeforeRereg"], "");
    assert_eq!(after_json["tokAfterRereg"], "rgb(9, 8, 7)");
    assert_eq!(after_json["col"], "rgb(0, 0, 0)");
    assert_eq!(after_json["hlSize"], 0);
    assert_eq!(after_json["adoptedLen"], 0);
    assert_eq!(after_json["leakGone"], true);
}
