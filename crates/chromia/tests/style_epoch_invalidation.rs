//! Integration tests verifying event-driven `DomState::style_epoch` tracking:
//! - Non-stylesheet DOM mutations do NOT bump `style_epoch` (O(1) `ensure_doc_rules` hit)
//! - Every `<style>` DOM mutation, `<style>` attribute mutation, CSSOM sheet/rule
//!   mutation, `adoptedStyleSheets` update, and iframe `<style>` mutation DOES bump
//!   `style_epoch` and updates computed layout (`getBoundingClientRect`) and
//!   `getComputedStyle` immediately.

use chromia::html_parser::parse_html;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::state::DomState;

fn make_runtime(html: &str, initial_stylesheets: &[&str]) -> BrowserJsRuntime {
    let dom = parse_html(html);
    let mut rt = BrowserJsRuntime::new(parse_html("<!doctype html><html><body></body></html>"));
    let sheets = initial_stylesheets
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    rt.replace_dom(dom, sheets);
    rt
}

fn style_epoch(rt: &mut BrowserJsRuntime) -> u64 {
    rt.op_state().borrow().borrow::<DomState>().style_epoch()
}

fn layout_generation(rt: &mut BrowserJsRuntime) -> u64 {
    rt.op_state()
        .borrow()
        .borrow::<DomState>()
        .layout_engine
        .generation()
}

fn eval_str(rt: &mut BrowserJsRuntime, script: &str) -> String {
    rt.execute_script(script, None)
        .unwrap_or_else(|e| panic!("script failed: {e}\nscript: {script}"))
}

fn eval_f64(rt: &mut BrowserJsRuntime, script: &str) -> f64 {
    eval_str(rt, script)
        .trim()
        .parse::<f64>()
        .expect("numeric JS result")
}

fn box_w(rt: &mut BrowserJsRuntime) -> f64 {
    eval_f64(
        rt,
        "document.getElementById('box').getBoundingClientRect().width",
    )
}

fn box_color(rt: &mut BrowserJsRuntime) -> String {
    eval_str(rt, "getComputedStyle(document.getElementById('box')).color")
}

fn eval_expect_style_bump(rt: &mut BrowserJsRuntime, script: &str) {
    let before = style_epoch(rt);
    eval_str(rt, script);
    assert!(
        style_epoch(rt) > before,
        "expected style_epoch bump for script:\n{script}"
    );
}

#[test]
fn non_style_dom_mutations_keep_style_epoch_constant() {
    let mut rt = make_runtime(
        "<!doctype html><html><head><style>#box { width: 100px; height: 20px; }</style></head>\
         <body><div id='box'></div><div id='list'></div><span id='label'>init</span></body></html>",
        &["#box { width: 100px; height: 20px; }"],
    );

    assert_eq!(box_w(&mut rt), 100.0);
    let epoch0 = style_epoch(&mut rt);
    let gen0 = layout_generation(&mut rt);

    eval_str(
        &mut rt,
        r#"
        const list = document.getElementById('list');
        for (let i = 0; i < 10; i++) {
            const d = document.createElement('div');
            d.className = 'row-' + i;
            d.setAttribute('data-idx', String(i));
            d.textContent = 'item ' + i;
            list.appendChild(d);
        }
        list.firstChild.remove();
        document.getElementById('label').textContent = 'updated text';
        document.getElementById('label').firstChild.data = 'updated again';
        list.insertAdjacentHTML('beforeend', '<p>plain paragraph</p>');
        "#,
    );

    assert_eq!(
        style_epoch(&mut rt),
        epoch0,
        "non-style DOM mutations must NEVER bump style_epoch"
    );
    assert!(
        layout_generation(&mut rt) > gen0,
        "layout generation should still advance on structural DOM mutations"
    );
    assert_eq!(box_w(&mut rt), 100.0);
}

#[test]
fn dynamic_style_dom_insert_edit_move_and_remove_bump_style_epoch() {
    let mut rt = make_runtime(
        "<!doctype html><html><head></head><body><div id='box'></div><div id='holder'></div></body></html>",
        &[],
    );
    let initial_w = box_w(&mut rt);
    assert!(initial_w > 500.0, "block div starts at viewport width");

    // 1. Append <style> directly.
    eval_expect_style_bump(
        &mut rt,
        r#"
        window.__s = document.createElement('style');
        window.__s.textContent = '#box { width: 140px; height: 20px; }';
        document.head.appendChild(window.__s);
        "#,
    );
    assert_eq!(box_w(&mut rt), 140.0);

    // 2. Edit style.textContent.
    eval_expect_style_bump(
        &mut rt,
        "window.__s.textContent = '#box { width: 180px; }';",
    );
    assert_eq!(box_w(&mut rt), 180.0);

    // 3. Edit style.firstChild.data (CharacterData inside <style>).
    eval_expect_style_bump(
        &mut rt,
        "window.__s.firstChild.data = '#box { width: 220px; }';",
    );
    assert_eq!(box_w(&mut rt), 220.0);

    // 4. Append a second Text node to <style>, then remove it.
    eval_expect_style_bump(
        &mut rt,
        r#"
        window.__t = document.createTextNode(' #box { width: 260px; }');
        window.__s.appendChild(window.__t);
        "#,
    );
    assert_eq!(box_w(&mut rt), 260.0);

    eval_expect_style_bump(&mut rt, "window.__s.removeChild(window.__t);");
    assert_eq!(box_w(&mut rt), 220.0);

    // 5. Move text node OUT of <style> into another element.
    eval_expect_style_bump(
        &mut rt,
        "document.getElementById('holder').appendChild(window.__s.firstChild);",
    );
    assert_eq!(box_w(&mut rt), initial_w);

    // 6. Edit style via innerHTML & innerText.
    eval_expect_style_bump(&mut rt, "window.__s.innerHTML = '#box { width: 310px; }';");
    assert_eq!(box_w(&mut rt), 310.0);

    eval_expect_style_bump(&mut rt, "window.__s.innerText = '#box { width: 330px; }';");
    assert_eq!(box_w(&mut rt), 330.0);

    // 7. Remove <style>.
    eval_expect_style_bump(&mut rt, "window.__s.remove();");
    assert_eq!(box_w(&mut rt), initial_w);

    // 8. Append and remove a wrapper <div><style>...</style></div> subtree.
    eval_expect_style_bump(
        &mut rt,
        r#"
        const wrap = document.createElement('div');
        const innerStyle = document.createElement('style');
        innerStyle.textContent = '#box { width: 275px; }';
        wrap.appendChild(innerStyle);
        document.body.appendChild(wrap);
        window.__wrap = wrap;
        "#,
    );
    assert_eq!(box_w(&mut rt), 275.0);

    eval_expect_style_bump(&mut rt, "window.__wrap.remove();");
    assert_eq!(box_w(&mut rt), initial_w);
}

#[test]
fn style_attributes_html_injection_and_document_write_bump_style_epoch() {
    let mut rt = make_runtime(
        "<!doctype html><html><head></head><body><div id='box'></div><div id='slot'></div></body></html>",
        &[],
    );
    let initial_w = box_w(&mut rt);

    // 1. <style media="print"> ignored initially, then setAttribute("media", "screen") activates it.
    eval_str(
        &mut rt,
        r#"
        window.__ms = document.createElement('style');
        window.__ms.setAttribute('media', 'print');
        window.__ms.textContent = '#box { width: 155px; }';
        document.head.appendChild(window.__ms);
        "#,
    );
    assert_eq!(box_w(&mut rt), initial_w);

    eval_expect_style_bump(&mut rt, "window.__ms.setAttribute('media', 'screen');");
    assert_eq!(box_w(&mut rt), 155.0);

    eval_expect_style_bump(&mut rt, "window.__ms.setAttribute('disabled', '');");
    eval_expect_style_bump(&mut rt, "window.__ms.setAttribute('type', 'text/css');");
    eval_expect_style_bump(&mut rt, "window.__ms.remove();");

    // 2. innerHTML / insertAdjacentHTML / setHTMLUnsafe / outerHTML with <style>.
    eval_expect_style_bump(
        &mut rt,
        "document.getElementById('slot').innerHTML = '<style>#box { width: 190px; }</style>';",
    );
    assert_eq!(box_w(&mut rt), 190.0);

    eval_expect_style_bump(&mut rt, "document.getElementById('slot').innerHTML = '';");
    assert_eq!(box_w(&mut rt), initial_w);

    eval_expect_style_bump(
        &mut rt,
        "document.getElementById('slot').insertAdjacentHTML('beforeend', '<style>#box { width: 205px; }</style>');",
    );
    assert_eq!(box_w(&mut rt), 205.0);

    eval_expect_style_bump(
        &mut rt,
        "document.getElementById('slot').setHTMLUnsafe('<style>#box { width: 215px; }</style>');",
    );
    assert_eq!(box_w(&mut rt), 215.0);

    eval_expect_style_bump(
        &mut rt,
        "document.getElementById('slot').outerHTML = '<div id=\"slot\"><style>#box { width: 235px; }</style></div>';",
    );
    assert_eq!(box_w(&mut rt), 235.0);

    // 3. document.write('<style>...')
    eval_expect_style_bump(
        &mut rt,
        "document.write('<style>#box { width: 245px; }</style>');",
    );
    assert_eq!(box_w(&mut rt), 245.0);
}

#[test]
fn cssom_stylesheet_and_adopted_stylesheets_bump_style_epoch() {
    let mut rt = make_runtime(
        "<!doctype html><html><head><style>#box { width: 100px; color: rgb(1, 2, 3); }</style></head>\
         <body><div id='box'></div></body></html>",
        &["#box { width: 100px; color: rgb(1, 2, 3); }"],
    );
    assert_eq!(box_w(&mut rt), 100.0);

    // 1. sheet.insertRule + CSSStyleRule.style mutation + deleteRule + replaceSync.
    eval_expect_style_bump(
        &mut rt,
        "document.styleSheets[0].insertRule('#box { width: 280px; }', 1);",
    );
    assert_eq!(box_w(&mut rt), 280.0);

    eval_expect_style_bump(
        &mut rt,
        "document.styleSheets[0].cssRules[1].style.width = '315px';",
    );
    assert_eq!(box_w(&mut rt), 315.0);

    eval_expect_style_bump(&mut rt, "document.styleSheets[0].deleteRule(1);");
    assert_eq!(box_w(&mut rt), 100.0);

    eval_expect_style_bump(
        &mut rt,
        "document.styleSheets[0].replaceSync('#box { width: 340px; }');",
    );
    assert_eq!(box_w(&mut rt), 340.0);

    // 2. Constructable CSSStyleSheet + adoptedStyleSheets + disabled + mediaText.
    eval_expect_style_bump(
        &mut rt,
        r#"
        window.__cs = new CSSStyleSheet();
        window.__cs.replaceSync('#box { color: rgb(10, 20, 30); }');
        document.adoptedStyleSheets = [window.__cs];
        "#,
    );
    assert_eq!(box_color(&mut rt), "rgb(10, 20, 30)");

    eval_expect_style_bump(&mut rt, "window.__cs.disabled = true;");
    assert_ne!(box_color(&mut rt), "rgb(10, 20, 30)");

    eval_expect_style_bump(&mut rt, "window.__cs.disabled = false;");
    assert_eq!(box_color(&mut rt), "rgb(10, 20, 30)");

    eval_expect_style_bump(&mut rt, "window.__cs.media.mediaText = 'print';");
    assert_ne!(box_color(&mut rt), "rgb(10, 20, 30)");
}

#[test]
fn iframe_style_mutations_bump_style_epoch_and_stay_isolated() {
    let mut rt = make_runtime(
        "<!doctype html><html><head><style>#box { width: 100px; }</style></head>\
         <body><div id='box'></div><iframe id='fr'></iframe></body></html>",
        &["#box { width: 100px; }"],
    );
    let iframe_box_w = |rt: &mut BrowserJsRuntime| {
        eval_f64(
            rt,
            "document.getElementById('fr').contentDocument.getElementById('box').getBoundingClientRect().width",
        )
    };

    eval_str(
        &mut rt,
        r#"
        {
            const idoc = document.getElementById('fr').contentDocument;
            const innerBox = idoc.createElement('div');
            innerBox.id = 'box';
            idoc.body.appendChild(innerBox);
        }
        "#,
    );
    eval_expect_style_bump(
        &mut rt,
        r#"
        {
            const idoc = document.getElementById('fr').contentDocument;
            const st = idoc.createElement('style');
            st.textContent = '#box { width: 177px; }';
            idoc.head.appendChild(st);
            window.__iframeStyle = st;
        }
        "#,
    );
    assert_eq!(iframe_box_w(&mut rt), 177.0);
    assert_eq!(
        box_w(&mut rt),
        100.0,
        "iframe <style> must stay isolated from main document"
    );

    eval_expect_style_bump(
        &mut rt,
        "window.__iframeStyle.textContent = '#box { width: 244px; }';",
    );
    assert_eq!(iframe_box_w(&mut rt), 244.0);
}
