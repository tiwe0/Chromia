//! Offline regression tests for Tailwind CSS v4 pseudo-element rules,
//! W3C Selectors Level 4 pseudo-element matching isolation, `getComputedStyle(el, pseudoElt)`,
//! layout rule exclusion, and CSS Values 4 `lh`/`rlh` units.

use chromia::stealth::StealthProfile;
use chromia::{LocatorQuery, Page};

const TAILWIND_V4_PREFLIGHT_HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
<style>
@layer theme, base, components, utilities;
@layer base {
  *, ::after, ::before, ::backdrop, ::file-selector-button {
    box-sizing: border-box;
    border: 0 solid;
    margin: 0;
    padding: 0;
  }
  ::-webkit-date-and-time-value {
    min-height: 1lh;
    text-align: inherit;
  }
  ::-webkit-datetime-edit {
    display: inline-flex;
  }
  button, input:where([type="button"], [type="reset"], [type="submit"]), ::file-selector-button {
    appearance: button;
  }
}
@layer utilities {
  .container { width: 800px; }
  .card { color: rgb(10, 20, 30); }
}
button::before {
  content: "x";
  display: none;
}
.card > button.primary::after {
  content: "!";
  display: inline-block;
}
div::before > span {
  display: none;
}
#lh-calc {
  min-height: calc(1lh + 6px);
}
</style>
</head>
<body>
  <div class="container">
    <div id="hero">Hello Tailwind v4</div>
    <div class="card">
      <button id="cta" class="primary" style="background-color: rgb(1, 2, 3);">Click</button>
      <span id="nested-span">Visible child</span>
    </div>
    <input id="date-input" type="date">
    <div id="lh-box" style="min-height: 3lh;">Line height box</div>
    <div id="lh-calc">Calc lh box</div>
  </div>
</body>
</html>"#;

#[tokio::test]
async fn tailwind_v4_pseudo_elements_never_match_elements_or_leak_styles() {
    let mut page = Page::from_html(TAILWIND_V4_PREFLIGHT_HTML, None::<StealthProfile>)
        .await
        .expect("Page::from_html");

    // 1. Standalone pseudo-elements in Tailwind v4 preflight MUST NOT leak onto elements.
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('hero')).display")
            .unwrap(),
        "block",
        "div must keep block display, never inline-flex from ::-webkit-datetime-edit"
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('hero')).minHeight")
            .unwrap(),
        "",
        "div must not inherit min-height: 1lh from ::-webkit-date-and-time-value"
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('hero')).boxSizing")
            .unwrap(),
        "border-box",
        "normal `*` selector in @layer base must still match elements"
    );

    // 2. Compound & combinator pseudo-element rules must not leak onto buttons or children.
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('cta')).display")
            .unwrap(),
        "block",
        "button::before {{ display: none }} must not leak onto button"
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('nested-span')).display")
            .unwrap(),
        "block",
        "div::before > span {{ display: none }} must not match span"
    );

    // 3. DOM selector APIs must never match pseudo-element selectors.
    assert_eq!(
        page.evaluate("document.querySelectorAll('::-webkit-datetime-edit').length")
            .unwrap(),
        "0"
    );
    assert_eq!(
        page.evaluate("document.querySelectorAll('button::before').length")
            .unwrap(),
        "0"
    );
    assert_eq!(
        page.evaluate("document.querySelector('::-webkit-datetime-edit') === null")
            .unwrap(),
        "true"
    );
    assert_eq!(
        page.evaluate("document.getElementById('hero').matches('::-webkit-datetime-edit')")
            .unwrap(),
        "false"
    );
    assert_eq!(
        page.evaluate("document.getElementById('cta').matches('button::before')")
            .unwrap(),
        "false"
    );
    // Nothing may follow a pseudo-element.
    assert_eq!(
        page.evaluate(
            "try { document.getElementById('nested-span').matches('div::before > span') }
             catch (error) { error.name }"
        )
        .unwrap(),
        "SyntaxError"
    );
    assert_eq!(
        page.evaluate("document.getElementById('cta').matches('button')")
            .unwrap(),
        "true"
    );
}

#[tokio::test]
async fn get_computed_style_resolves_pseudo_elements_cleanly() {
    let mut page = Page::from_html(TAILWIND_V4_PREFLIGHT_HTML, None::<StealthProfile>)
        .await
        .expect("Page::from_html");

    // ::before and legacy :before / case-insensitive ::BEFORE resolve button::before rules.
    for pseudo in ["::before", ":before", "::BEFORE"] {
        assert_eq!(
            page.evaluate(&format!(
                "getComputedStyle(document.getElementById('cta'), '{pseudo}').display"
            ))
            .unwrap(),
            "none",
            "expected button::before display: none for {pseudo}"
        );
        assert_eq!(
            page.evaluate(&format!(
                "getComputedStyle(document.getElementById('cta'), '{pseudo}').content"
            ))
            .unwrap(),
            "\"x\"",
            "expected button::before content for {pseudo}"
        );
    }

    // Combinator pseudo-element rule `.card > button.primary::after`.
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('cta'), '::after').display")
            .unwrap(),
        "inline-block"
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('cta'), '::after').content")
            .unwrap(),
        "\"!\""
    );

    // Pseudo-elements inherit inheritable properties from originating element,
    // but do NOT copy non-inherited inline styles like background-color.
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('cta'), '::before').color")
            .unwrap(),
        "rgb(10, 20, 30)"
    );
    assert_eq!(
        page.evaluate(
            "getComputedStyle(document.getElementById('cta'), '::before').backgroundColor"
        )
        .unwrap(),
        "rgba(0, 0, 0, 0)"
    );

    // Vendor pseudo-elements resolve via getComputedStyle(el, "::-webkit-*").
    assert_eq!(
        page.evaluate(
            "getComputedStyle(document.getElementById('date-input'), '::-webkit-datetime-edit').display"
        )
        .unwrap(),
        "inline-flex"
    );
    assert_eq!(
        page.evaluate(
            "getComputedStyle(document.getElementById('date-input'), '::-webkit-date-and-time-value').minHeight"
        )
        .unwrap(),
        "1lh"
    );

    // Invalid pseudoElt strings return empty styles without leaking element styles.
    assert_eq!(
        page.evaluate(
            "getComputedStyle(document.getElementById('hero'), 'invalid-pseudo').display"
        )
        .unwrap(),
        ""
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('hero'), 'invalid-pseudo').length")
            .unwrap(),
        "0"
    );
    // Empty pseudoElt string behaves as element style and hits cache.
    assert_eq!(
        page.evaluate(
            "getComputedStyle(document.getElementById('hero'), '') === getComputedStyle(document.getElementById('hero'))"
        )
        .unwrap(),
        "true"
    );
}

#[tokio::test]
async fn tailwind_v4_layout_visibility_and_lh_units() {
    let mut page = Page::from_html(TAILWIND_V4_PREFLIGHT_HTML, None::<StealthProfile>)
        .await
        .expect("Page::from_html");

    // Locators report visible for div, button, and nested span despite pseudo-element rules.
    assert!(
        page.locator_is_visible(&LocatorQuery::new("#hero"))
            .await
            .expect("hero visible")
    );
    assert!(
        page.locator_is_visible(&LocatorQuery::new("#cta"))
            .await
            .expect("button visible despite button::before display:none")
    );
    assert!(
        page.locator_is_visible(&LocatorQuery::new("#nested-span"))
            .await
            .expect("span visible despite div::before > span display:none")
    );

    // Block div inside 800px container keeps full block width (not shrunk to inline-flex).
    let hero_box = page
        .locator_bounding_box(&LocatorQuery::new("#hero"))
        .await
        .expect("hero bbox")
        .expect("hero has layout box");
    assert!(
        hero_box.width >= 799.0,
        "expected full block width (~800px), got {}",
        hero_box.width
    );

    // `min-height: 3lh` at 16px layout font-size resolves to ~57.6px (3 * 16 * 1.2),
    // far taller than an unstyled single-line box (~19px).
    let lh_box = page
        .locator_bounding_box(&LocatorQuery::new("#lh-box"))
        .await
        .expect("lh box bbox")
        .expect("lh box has layout box");
    assert!(
        lh_box.height >= 57.0,
        "expected min-height: 3lh (~57.6px), got {}",
        lh_box.height
    );

    // `calc(1lh + 6px)` resolves cleanly at default 16px font-size -> 19.2 + 6 = 25.2px.
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('lh-calc')).minHeight")
            .unwrap(),
        "25.2px"
    );
}
