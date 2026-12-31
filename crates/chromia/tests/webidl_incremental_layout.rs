//! End-to-end WebIDL JS tests verifying Wave 3 Track 3B granular layout
//! invalidation (`mark_children_dirty` / `mark_node_style_dirty`) wired through
//! DOM, inline style, `classList`, `CharacterData`, and `innerHTML` mutations:
//! - Localized DOM/style/class/text mutations execute incremental layout passes
//!   (`incremental_pass_count() > 0`, `full_rebuild_count()` stays constant)
//!   while producing exact CSS geometry (`getBoundingClientRect`, `scrollHeight`).
//! - Cross-parent `insertBefore` / `appendChild` moves update both old and new
//!   parents incrementally with exact geometry.
//! - `<style>` mutations bump `style_epoch` and cleanly trigger a full rebuild.

use chromia::html_parser::parse_html;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::state::DomState;

fn make_runtime(html: &str, stylesheets: &[&str]) -> BrowserJsRuntime {
    let dom = parse_html(html);
    let mut rt = BrowserJsRuntime::new(parse_html("<!doctype html><html><body></body></html>"));
    let sheets = stylesheets.iter().map(|s| (*s).to_string()).collect();
    rt.replace_dom(dom, sheets);
    rt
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

fn layout_counts(rt: &mut BrowserJsRuntime) -> (u64, u64) {
    let op = rt.op_state();
    let borrowed = op.borrow();
    let ds = borrowed.borrow::<DomState>();
    (
        ds.layout_engine.incremental_pass_count(),
        ds.layout_engine.full_rebuild_count(),
    )
}

fn style_epoch(rt: &mut BrowserJsRuntime) -> u64 {
    rt.op_state().borrow().borrow::<DomState>().style_epoch()
}

fn rect_top_height(rt: &mut BrowserJsRuntime, id: &str) -> (f64, f64) {
    let out = eval_str(
        rt,
        &format!(
            "(() => {{ const r = document.getElementById('{id}').getBoundingClientRect(); return r.top + ',' + r.height; }})()"
        ),
    );
    let (t, h) = out.trim().split_once(',').expect("top,height pair");
    (t.parse().expect("top"), h.parse().expect("height"))
}

const BASE_CSS: &str = r#"
    body { margin: 0; padding: 0; }
    .card { display: block; height: 40px; width: 200px; }
    .tall { height: 90px; }
    .hidden { display: none; }
    #scrollbox { display: block; width: 200px; height: 100px; overflow: hidden; }
"#;

const BASE_HTML: &str = concat!(
    "<!doctype html><html><head><style>",
    "body { margin: 0; padding: 0; }",
    " .card { display: block; height: 40px; width: 200px; }",
    " .tall { height: 90px; }",
    " .hidden { display: none; }",
    " #scrollbox { display: block; width: 200px; height: 100px; overflow: hidden; }",
    "</style></head><body>",
    "<div id=\"colA\"><div id=\"c1\" class=\"card\">one</div><div id=\"c2\" class=\"card\">two</div></div>",
    "<div id=\"colB\"><div id=\"b1\" class=\"card\">b-one</div></div>",
    "<div id=\"scrollbox\"><div id=\"s1\" class=\"card\">s1</div><div id=\"s2\" class=\"card\">s2</div></div>",
    "<div id=\"txtbox\" style=\"display: flex\"><span id=\"txtspan\">hi</span></div>",
    "<div id=\"footer\" class=\"card\">foot</div>",
    "</body></html>"
);

#[test]
fn webidl_dom_style_class_text_and_move_run_incremental_passes_with_exact_geometry() {
    let mut rt = make_runtime(BASE_HTML, &[BASE_CSS]);

    // Initial layout pass triggers exactly 1 full rebuild and 0 incremental passes.
    assert_eq!(rect_top_height(&mut rt, "c1"), (0.0, 40.0));
    assert_eq!(rect_top_height(&mut rt, "c2"), (40.0, 40.0));
    assert_eq!(rect_top_height(&mut rt, "b1"), (80.0, 40.0));
    assert_eq!(layout_counts(&mut rt), (0, 1));
    let epoch0 = style_epoch(&mut rt);

    // 1. Inline style mutation (`el.style.height`) -> incremental pass, shifts siblings by +60px.
    eval_str(
        &mut rt,
        "document.getElementById('c1').style.height = '100px';",
    );
    assert_eq!(rect_top_height(&mut rt, "c1"), (0.0, 100.0));
    assert_eq!(rect_top_height(&mut rt, "c2"), (100.0, 40.0));
    assert_eq!(rect_top_height(&mut rt, "b1"), (140.0, 40.0));
    assert_eq!(layout_counts(&mut rt), (1, 1));

    // 2. `classList.toggle('tall')` -> incremental pass (+50px on c2).
    eval_str(
        &mut rt,
        "document.getElementById('c2').classList.toggle('tall');",
    );
    assert_eq!(rect_top_height(&mut rt, "c2"), (100.0, 90.0));
    assert_eq!(rect_top_height(&mut rt, "b1"), (190.0, 40.0));
    assert_eq!(layout_counts(&mut rt), (2, 1));

    // 3. `appendChild` -> incremental pass, increases `scrollHeight` on #scrollbox.
    assert_eq!(
        eval_f64(&mut rt, "document.getElementById('scrollbox').scrollHeight"),
        100.0
    );
    eval_str(
        &mut rt,
        r#"
        const sb = document.getElementById('scrollbox');
        const c = document.createElement('div');
        c.id = 's3';
        c.className = 'card';
        sb.appendChild(c);
        const c4 = document.createElement('div');
        c4.id = 's4';
        c4.className = 'card';
        sb.appendChild(c4);
        "#,
    );
    assert_eq!(
        eval_f64(&mut rt, "document.getElementById('scrollbox').scrollHeight"),
        160.0
    );
    assert_eq!(layout_counts(&mut rt), (3, 1));

    // 4. `removeChild` -> incremental pass, shrinks `scrollHeight` back.
    eval_str(
        &mut rt,
        "document.getElementById('scrollbox').removeChild(document.getElementById('s4'));",
    );
    assert_eq!(
        eval_f64(&mut rt, "document.getElementById('scrollbox').scrollHeight"),
        120.0
    );
    assert_eq!(layout_counts(&mut rt), (4, 1));

    // 5. Cross-parent `insertBefore` move (`c2` from `#colA` into `#colB` before `b1`):
    //    `old_parent` is marked before `new_parent` so move stays 100% incremental!
    eval_str(
        &mut rt,
        "document.getElementById('colB').insertBefore(document.getElementById('c2'), document.getElementById('b1'));",
    );
    assert_eq!(rect_top_height(&mut rt, "c2"), (100.0, 90.0));
    assert_eq!(rect_top_height(&mut rt, "b1"), (190.0, 40.0));
    assert_eq!(
        eval_f64(
            &mut rt,
            "document.getElementById('colA').getBoundingClientRect().height"
        ),
        100.0
    );
    assert_eq!(
        eval_f64(
            &mut rt,
            "document.getElementById('colB').getBoundingClientRect().height"
        ),
        130.0
    );
    assert_eq!(layout_counts(&mut rt), (5, 1));

    // 6. `display: none` toggle off and back on -> both incremental passes!
    eval_str(
        &mut rt,
        "document.getElementById('c2').classList.add('hidden');",
    );
    assert_eq!(rect_top_height(&mut rt, "c2"), (0.0, 0.0));
    assert_eq!(rect_top_height(&mut rt, "b1"), (100.0, 40.0));
    assert_eq!(layout_counts(&mut rt), (6, 1));

    eval_str(
        &mut rt,
        "document.getElementById('c2').classList.remove('hidden');",
    );
    assert_eq!(rect_top_height(&mut rt, "c2"), (100.0, 90.0));
    assert_eq!(rect_top_height(&mut rt, "b1"), (190.0, 40.0));
    assert_eq!(layout_counts(&mut rt), (7, 1));

    // 7. In-place `CharacterData` (`textNode.data = ...`) -> incremental pass!
    let w_before = eval_f64(
        &mut rt,
        "document.getElementById('txtspan').getBoundingClientRect().width",
    );
    eval_str(
        &mut rt,
        "document.getElementById('txtspan').firstChild.data = 'much longer text content here';",
    );
    let w_after = eval_f64(
        &mut rt,
        "document.getElementById('txtspan').getBoundingClientRect().width",
    );
    assert!(w_after > w_before, "text width must expand after data edit");
    assert_eq!(layout_counts(&mut rt), (8, 1));

    // 8. `el.innerHTML` (no `<style>`) -> incremental pass!
    eval_str(
        &mut rt,
        "document.getElementById('colA').innerHTML = '<div id=\"c1\" class=\"card\" style=\"height: 60px\">rebuilt</div>';",
    );
    assert_eq!(rect_top_height(&mut rt, "c1"), (0.0, 60.0));
    assert_eq!(rect_top_height(&mut rt, "c2"), (60.0, 90.0));
    assert_eq!(layout_counts(&mut rt), (9, 1));

    // Zero style_epoch bumps across all 9 non-style mutations!
    assert_eq!(style_epoch(&mut rt), epoch0);

    // 9. Appending a `<style>` element MUST bump `style_epoch` AND trigger a full rebuild!
    eval_str(
        &mut rt,
        r#"
        const st = document.createElement('style');
        st.textContent = '.tall { height: 150px; }';
        document.head.appendChild(st);
        "#,
    );
    assert!(style_epoch(&mut rt) > epoch0);
    assert_eq!(rect_top_height(&mut rt, "c2"), (60.0, 150.0));
    assert_eq!(rect_top_height(&mut rt, "b1"), (210.0, 40.0));
    assert_eq!(layout_counts(&mut rt), (9, 2));
}

#[test]
fn style_epoch_and_incremental_handle_detached_fragment_and_shadow_root_safely() {
    let mut rt = make_runtime(BASE_HTML, &[BASE_CSS]);
    assert_eq!(rect_top_height(&mut rt, "c1"), (0.0, 40.0));
    assert_eq!(layout_counts(&mut rt), (0, 1));

    // Inserting a DocumentFragment containing a live node moved from #colA into #colB:
    // Moving into the fragment marks #colA dirty; inserting the fragment marks #colB dirty.
    eval_str(
        &mut rt,
        r#"
        const frag = document.createDocumentFragment();
        frag.appendChild(document.getElementById('c1'));
        document.getElementById('colB').appendChild(frag);
        "#,
    );
    assert_eq!(
        eval_f64(
            &mut rt,
            "document.getElementById('colA').getBoundingClientRect().height"
        ),
        40.0
    );
    assert_eq!(
        eval_f64(
            &mut rt,
            "document.getElementById('colB').getBoundingClientRect().height"
        ),
        80.0
    );
    assert_eq!(layout_counts(&mut rt), (1, 1));

    // Mutating a ShadowRoot must escalate safely to a full rebuild (never silently skip).
    eval_str(
        &mut rt,
        r#"
        const host = document.createElement('div');
        document.body.appendChild(host);
        const sr = host.attachShadow({ mode: 'open' });
        sr.innerHTML = '<div style="height: 25px">shadow</div>';
        "#,
    );
    let _ = eval_f64(
        &mut rt,
        "document.getElementById('footer').getBoundingClientRect().top",
    );
    let (_, full_after_shadow) = layout_counts(&mut rt);
    assert_eq!(full_after_shadow, 2);
}
