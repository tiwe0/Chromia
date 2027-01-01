//! Track N5 regression, isolation, incremental OOF layout parity, and
//! differential fuzz suite for `DomQueryIndex` and `layout_full` elimination.

use std::collections::HashMap;

use chromia::css_selectors::{matches_any, parse_selector_list};
use chromia::dom::Dom;
use chromia::dom::element::{DomElement, ScopeMode};
use chromia::dom::node::{Attribute, NodeData, NodeId, QualName, ShadowOptions, ShadowRootMode};
use chromia::html_parser::parse_html;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::state::{CachedRule, DomState};
use chromia::layout::{CompiledLayoutRuleIndex, LayoutEngine, Viewport};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, upper: usize) -> usize {
        (self.next() as usize) % upper
    }
}

fn make_runtime(html: &str, stylesheets: &[&str]) -> BrowserJsRuntime {
    let dom = parse_html(html);
    let mut rt = BrowserJsRuntime::new(parse_html("<!doctype html><html><body></body></html>"));
    rt.replace_dom(dom, stylesheets.iter().map(|s| (*s).to_string()).collect());
    rt
}

fn eval_str(rt: &mut BrowserJsRuntime, script: &str) -> String {
    rt.execute_script(script, None)
        .unwrap_or_else(|e| panic!("script failed: {e}\nscript: {script}"))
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

fn make_rule(sel: &str, decls_css: &str) -> CachedRule {
    CachedRule {
        selector_str: sel.to_string(),
        selectors: parse_selector_list(sel).unwrap(),
        declarations: decls_css
            .split(';')
            .filter_map(|p| p.split_once(':'))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect::<HashMap<_, _>>(),
    }
}

fn set_attr(dom: &mut Dom, id: NodeId, name: &str, val: Option<&str>) {
    if let Some(el) = dom.get_mut(id).and_then(|n| n.as_element_mut()) {
        if let Some(v) = val {
            if let Some(a) = el
                .attrs
                .iter_mut()
                .find(|a| a.name.local.eq_ignore_ascii_case(name))
            {
                a.value = v.to_string();
            } else {
                el.attrs.push(Attribute {
                    name: QualName::new(name),
                    value: v.to_string(),
                });
            }
        } else {
            el.attrs
                .retain(|a| !a.name.local.eq_ignore_ascii_case(name));
        }
    }
}

fn mk_el(dom: &mut Dom, tag: &str, attrs: &[(&str, &str)]) -> NodeId {
    let list = attrs
        .iter()
        .map(|(k, v)| Attribute {
            name: QualName::new(*k),
            value: (*v).to_string(),
        })
        .collect();
    dom.create_element(QualName::new(tag), list)
}

fn assert_layout_parity(
    label: &str,
    dom: &Dom,
    index: &CompiledLayoutRuleIndex,
    nodes: &[NodeId],
    inc: &mut LayoutEngine,
) {
    inc.compute_for_root_with_index(dom, NodeId::DOCUMENT, index, 1);
    let mut fresh = LayoutEngine::new(inc.viewport());
    fresh.compute_for_root_with_index(dom, NodeId::DOCUMENT, index, 1);
    for &nid in nodes {
        assert_eq!(
            (inc.has_layout_node(nid), inc.is_in_fixed_subtree(nid)),
            (fresh.has_layout_node(nid), fresh.is_in_fixed_subtree(nid)),
            "{label} node {nid:?}: layout/fixed mismatch"
        );
        let (r_inc, r_ref) = (
            inc.computed_bounding_rect(nid),
            fresh.computed_bounding_rect(nid),
        );
        assert!(
            (r_inc.x - r_ref.x).abs() < 1e-3
                && (r_inc.y - r_ref.y).abs() < 1e-3
                && (r_inc.width - r_ref.width).abs() < 1e-3
                && (r_inc.height - r_ref.height).abs() < 1e-3,
            "{label} node {nid:?}: rect mismatch inc={r_inc:?} fresh={r_ref:?}"
        );
    }
}

#[test]
fn dom_index_duplicate_ids_reparenting_and_attr_mutations() {
    let html = concat!(
        "<!doctype html><html><body>",
        "<div id=\"box\">",
        "  <span id=\"dup\" data-k=\"first\" class=\"a b\">1</span>",
        "  <p id=\"mid\" class=\"b c\"><em id=\"dup\" data-k=\"second\" class=\"a\">2</em></p>",
        "</div>",
        "<section id=\"tail\"><div id=\"dup\" data-k=\"third\" class=\"a b c\">3</div></section>",
        "</body></html>"
    );
    let mut rt = make_runtime(html, &[]);
    let res = eval_str(
        &mut rt,
        r#"(() => {
            const log = [];
            const k = (el) => el ? el.getAttribute('data-k') : 'null';
            const ks = (list) => Array.from(list).map(k).join(',');
            log.push(k(document.getElementById('dup')));
            log.push(k(document.querySelector('#dup')));
            log.push(ks(document.querySelectorAll('#dup')));

            const zero = document.createElement('div');
            zero.id = 'dup';
            zero.setAttribute('data-k', 'zero');
            zero.className = 'a b';
            document.body.insertBefore(zero, document.getElementById('box'));
            log.push(k(document.getElementById('dup')));
            log.push(ks(document.querySelectorAll('#dup')));

            const frag = document.createDocumentFragment();
            frag.appendChild(zero);
            log.push(k(document.getElementById('dup')));
            log.push(k(frag.getElementById('dup')));

            document.getElementById('dup').id = 'renamed';
            log.push(k(document.getElementById('dup')));
            document.getElementById('dup').remove();
            log.push(k(document.getElementById('dup')));

            document.body.insertBefore(frag, document.body.firstChild);
            log.push(k(document.getElementById('dup')));
            log.push(ks(document.querySelectorAll('#dup')));
            zero.removeAttribute('id');
            log.push(k(document.getElementById('dup')));

            log.push(document.getElementsByClassName('a b').length);
            log.push(document.getElementsByClassName('  ').length);
            log.push(document.getElementById('box').getElementsByTagName('SPAN').length);
            log.push(document.getElementById('box').getElementsByClassName('a').length);
            return log.join('|');
        })()"#,
    );
    assert_eq!(
        res,
        "first|first|first,second,third|zero|zero,first,second,third|first|zero|second|third|zero|zero,third|third|3|0|1|1"
    );
}

#[test]
fn detached_element_rects_and_off_dom_mutations_avoid_layout_full() {
    let html = concat!(
        "<!doctype html><html><head><style>",
        "body { margin: 0; } .box { display: block; width: 120px; height: 45px; }",
        " .gone { display: none; }",
        "</style></head><body>",
        "<div id=\"live\" class=\"box\">live</div>",
        "<div id=\"hidden\" class=\"box gone\">hidden</div>",
        "</body></html>"
    );
    let mut rt = make_runtime(html, &[]);

    // Detached queries before any connected layout must NOT trigger layout_full.
    let detached_before = eval_str(
        &mut rt,
        r#"(() => {
            const d = document.createElement('div');
            d.style.cssText = 'width: 200px; height: 80px; display: block;';
            const r = d.getBoundingClientRect();
            return [r.x, r.y, r.width, r.height, d.getClientRects().length].join(',');
        })()"#,
    );
    assert_eq!(detached_before, "0,0,0,0,0");
    assert_eq!(layout_counts(&mut rt), (0, 0));

    let live_res = eval_str(
        &mut rt,
        r#"(() => {
            const r = document.getElementById('live').getBoundingClientRect();
            const lr = document.getElementById('live').getClientRects();
            const hr = document.getElementById('hidden').getBoundingClientRect();
            const hrl = document.getElementById('hidden').getClientRects();
            return [r.width, r.height, lr.length, hr.width, hr.height, hrl.length].join(',');
        })()"#,
    );
    assert_eq!(live_res, "120,45,1,0,0,0");
    assert_eq!(layout_counts(&mut rt), (0, 1));
    let epoch0 = style_epoch(&mut rt);

    // 300 off-DOM mutations (exceeding 256 dirty_children cap) + detached rect
    // reads + normalize() must trigger ZERO layout passes and ZERO epoch bumps.
    let off_dom = eval_str(
        &mut rt,
        r#"(() => {
            let zeroRects = 0;
            for (let i = 0; i < 300; i++) {
                const f = document.createElement('div');
                f.innerHTML = '<span class="tmp">a</span><span>b</span>';
                const extra = document.createElement('p');
                extra.appendChild(document.createTextNode('x'));
                extra.appendChild(document.createTextNode('y'));
                extra.normalize();
                f.appendChild(extra);
                if (i % 6 === 0) {
                    const r = f.getBoundingClientRect();
                    if (r.width === 0 && r.height === 0 && f.getClientRects().length === 0) {
                        zeroRects++;
                    }
                }
            }
            document.body.normalize();
            const liveAfter = document.getElementById('live').getBoundingClientRect();
            return zeroRects + ':' + liveAfter.width + 'x' + liveAfter.height;
        })()"#,
    );
    assert_eq!(off_dom, "50:120x45");
    assert_eq!(layout_counts(&mut rt), (0, 1));
    assert_eq!(style_epoch(&mut rt), epoch0);
}

#[test]
fn jquery_oof_probe_html_and_body_stays_incremental_with_full_parity() {
    let rules = vec![
        make_rule("body", "margin:0;padding:0"),
        make_rule(".row", "display:block;width:300px;height:12px"),
        make_rule(".row:last-child", "height:18px"),
        make_rule(".rel-host", "display:block;position:relative;width:400px"),
        make_rule(".static-wrap", "display:block;width:200px;height:30px"),
        make_rule(
            ".probe",
            "display:block;position:absolute;top:15px;left:25px;width:110px;height:42px",
        ),
        make_rule(
            ".probe-auto",
            "display:block;position:absolute;width:80px;height:20px",
        ),
        make_rule(".probe-inner", "display:block;width:50px;height:16px"),
        make_rule(
            ".probe-fixed",
            "display:block;position:fixed;top:4px;left:6px;width:30px;height:10px",
        ),
        make_rule(".hidden", "display:none"),
    ];
    let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);

    let mut dom = Dom::new();
    let doctype = dom.create_doctype("html".into(), String::new(), String::new());
    dom.append_child(NodeId::DOCUMENT, doctype);
    let html = mk_el(&mut dom, "html", &[]);
    let body = mk_el(&mut dom, "body", &[]);
    dom.append_child(NodeId::DOCUMENT, html);
    dom.append_child(html, body);

    let rel_host = mk_el(&mut dom, "div", &[("class", "rel-host")]);
    let wrap1 = mk_el(&mut dom, "div", &[("class", "static-wrap")]);
    let wrap2 = mk_el(&mut dom, "div", &[("class", "static-wrap")]);
    dom.append_child(body, rel_host);
    dom.append_child(rel_host, wrap1);
    dom.append_child(rel_host, wrap2);

    let list = mk_el(&mut dom, "div", &[]);
    dom.append_child(body, list);
    let mut tracked = vec![html, body, rel_host, wrap1, wrap2, list];
    for i in 0..1000 {
        let row = mk_el(&mut dom, "div", &[("class", "row")]);
        let s1 = mk_el(&mut dom, "span", &[]);
        let t = dom.create_text(format!("r{i}"));
        dom.append_child(s1, t);
        dom.append_child(row, s1);
        dom.append_child(list, row);
        if i == 0 || i == 500 || i == 999 {
            tracked.push(row);
        }
    }

    let check =
        |label: &str, dom: &Dom, nodes: &[NodeId], eng: &mut LayoutEngine, full: u64, inc: u64| {
            assert_layout_parity(label, dom, &index, nodes, eng);
            assert_eq!(
                (eng.full_rebuild_count(), eng.incremental_pass_count()),
                (full, inc),
                "{label}"
            );
        };
    let mut engine = LayoutEngine::new(Viewport::new(1280.0, 800.0));
    check("initial", &dom, &tracked, &mut engine, 1, 0);

    // 1. jQuery `computeStyleTests` / `reliableTrDimensions` probe on `<html>`.
    let html_probe = mk_el(&mut dom, "div", &[("class", "probe")]);
    let probe_child = mk_el(&mut dom, "div", &[("class", "probe-inner")]);
    dom.append_child(html_probe, probe_child);
    dom.append_child(html, html_probe);
    engine.mark_children_dirty(html);
    let mut t1 = tracked.clone();
    t1.extend([html_probe, probe_child]);
    check("append-html-probe", &dom, &t1, &mut engine, 1, 1);

    set_attr(&mut dom, html_probe, "class", Some("probe hidden"));
    engine.mark_node_style_dirty(html_probe);
    check("hide-html-probe", &dom, &t1, &mut engine, 1, 2);

    set_attr(&mut dom, html_probe, "class", Some("probe"));
    engine.mark_node_style_dirty(html_probe);
    check("show-html-probe", &dom, &t1, &mut engine, 1, 3);

    dom.detach(html_probe);
    engine.mark_children_dirty(html);
    check("remove-html-probe", &dom, &tracked, &mut engine, 1, 4);

    // 2. Direct OOF probe on static `<body>` (CB = `root_doc`).
    let body_probe = mk_el(&mut dom, "div", &[("class", "probe")]);
    dom.append_child(body, body_probe);
    engine.mark_children_dirty(body);
    let mut t2 = tracked.clone();
    t2.push(body_probe);
    check("append-body-probe", &dom, &t2, &mut engine, 1, 5);

    dom.detach(body_probe);
    engine.mark_children_dirty(body);
    check("remove-body-probe", &dom, &tracked, &mut engine, 1, 6);

    // 3. Direct OOF probe with `top: auto` inside `wrap2` (CB = `.rel-host`).
    let rel_probe = mk_el(&mut dom, "div", &[("class", "probe-auto")]);
    dom.append_child(wrap2, rel_probe);
    engine.mark_children_dirty(wrap2);
    let mut t3 = tracked.clone();
    t3.push(rel_probe);
    check("append-rel-probe", &dom, &t3, &mut engine, 1, 7);

    dom.detach(rel_probe);
    engine.mark_children_dirty(wrap2);
    check("remove-rel-probe", &dom, &tracked, &mut engine, 1, 8);

    // 4. Soundness fallback: OOF probe with nested `position: fixed` escalates cleanly.
    let nested_probe = mk_el(&mut dom, "div", &[("class", "probe")]);
    let nested_fixed = mk_el(&mut dom, "div", &[("class", "probe-fixed")]);
    dom.append_child(nested_probe, nested_fixed);
    dom.append_child(html, nested_probe);
    engine.mark_children_dirty(html);
    let mut t4 = tracked.clone();
    t4.extend([nested_probe, nested_fixed]);
    assert_layout_parity("nested-fixed-fallback", &dom, &index, &t4, &mut engine);
    assert_eq!(engine.full_rebuild_count(), 2);
}

#[test]
fn webidl_jquery_oof_probe_and_normalize_stay_incremental() {
    let html = concat!(
        "<!doctype html><html><head><style>",
        "body { margin: 0; } #anchor { display: block; width: 200px; height: 50px; }",
        " #tbox { display: flex; }",
        "</style></head><body>",
        "<div id=\"anchor\">base</div>",
        "<div id=\"tbox\"><span id=\"ts\"></span></div>",
        "</body></html>"
    );
    let mut rt = make_runtime(html, &[]);

    let r0 = eval_str(
        &mut rt,
        "(() => { const r = document.getElementById('anchor').getBoundingClientRect(); return r.width + 'x' + r.height; })()",
    );
    assert_eq!(r0, "200x50");
    assert_eq!(layout_counts(&mut rt), (0, 1));

    let probe_res = eval_str(
        &mut rt,
        r#"(() => {
            const c = document.createElement('div');
            c.style.cssText = 'position:absolute;top:12px;left:34px;width:90px;height:28px;margin:0;padding:0;border:0';
            const inner = document.createElement('div');
            inner.style.cssText = 'width:40px;height:14px;';
            c.appendChild(inner);
            document.documentElement.appendChild(c);
            const rc = c.getBoundingClientRect();
            const ri = inner.getBoundingClientRect();
            document.documentElement.removeChild(c);
            const ra = document.getElementById('anchor').getBoundingClientRect();
            return [rc.left, rc.top, rc.width, rc.height, ri.width, ri.height, ra.width, ra.height].join(',');
        })()"#,
    );
    assert_eq!(probe_res, "34,12,90,28,40,14,200,50");
    let (inc, full) = layout_counts(&mut rt);
    assert_eq!(full, 1);
    assert!(inc >= 2, "expected >= 2 incremental passes, got {inc}");

    // Connected `normalize()` merging two stacked text nodes updates text width
    // incrementally (58px -> 106px) with zero `layout_full`.
    let norm_res = eval_str(
        &mut rt,
        r#"(() => {
            const ts = document.getElementById('ts');
            ts.appendChild(document.createTextNode('hello'));
            ts.appendChild(document.createTextNode(' world'));
            const w1 = ts.getBoundingClientRect().width;
            ts.normalize();
            const w2 = ts.getBoundingClientRect().width;
            return (ts.childNodes.length === 1 && w1 > 0 && w2 > w1) ? 'ok' : 'bad:' + w1 + ':' + w2;
        })()"#,
    );
    assert_eq!(norm_res, "ok");
    assert_eq!(layout_counts(&mut rt).1, 1);
}

#[test]
fn shadow_template_secondary_document_isolation_and_invalid_selectors() {
    let html = concat!(
        "<!doctype html><html><body>",
        "<div id=\"host\"></div>",
        "<template id=\"tpl\"><div id=\"secret\" class=\"only-tpl\"><b id=\"tplb\">T</b></div></template>",
        "<div id=\"real\" class=\"shared\">R</div>",
        "</body></html>"
    );
    let mut rt = make_runtime(html, &[]);
    let res = eval_str(
        &mut rt,
        r#"(() => {
            const out = [];
            const sr = document.getElementById('host').attachShadow({ mode: 'open' });
            const sh = document.createElement('span');
            sh.id = 'secret';
            sh.className = 'shared only-shadow';
            sr.appendChild(sh);

            // Access parser <template>.content (evicts into inert DocumentFragment)
            // plus append a dynamic <template> whose .content must stay isolated.
            const tplContent = document.getElementById('tpl').content;
            const dynTpl = document.createElement('template');
            dynTpl.innerHTML = '<b id="secret" class="only-tpl">D</b>';
            document.body.appendChild(dynTpl);

            const sub = document.implementation.createHTMLDocument('sub');
            const subEl = sub.createElement('span');
            subEl.id = 'secret';
            subEl.className = 'shared only-sub';
            sub.body.appendChild(subEl);

            out.push(document.getElementById('secret') === null);
            out.push(document.getElementsByClassName('only-shadow').length);
            out.push(document.getElementsByClassName('only-tpl').length);
            out.push(document.getElementsByClassName('only-sub').length);
            out.push(document.getElementsByClassName('shared').length);
            out.push(document.getElementsByTagName('span').length);
            out.push(document.getElementsByTagName('b').length);
            out.push(document.querySelectorAll('#secret').length);
            out.push(document.querySelectorAll('.shared').length);

            out.push(sr.getElementById('secret') === sh);
            out.push(sr.querySelectorAll('.only-shadow').length);
            out.push(tplContent.querySelector('#tplb') !== null);
            out.push(sub.getElementById('secret') === subEl);
            out.push(sub.querySelectorAll('.only-sub').length);

            const bads = ['', '   ', '.123', '#', 'div..foo', 'div[unclosed', '> div', 'div >'];
            let se = 0;
            for (const s of bads) {
                try { document.querySelector(s); } catch (e) { if (e.name === 'SyntaxError') se++; }
                try { document.querySelectorAll(s); } catch (e) { if (e.name === 'SyntaxError') se++; }
            }
            out.push(se === bads.length * 2);
            return out.join(',');
        })()"#,
    );
    assert_eq!(res, "true,0,0,0,1,0,0,0,1,true,1,true,true,1,true");
}

fn brute_collect_elements(dom: &Dom, root: NodeId, out: &mut Vec<NodeId>) {
    let mut cur = dom.get(root).and_then(|n| n.first_child);
    while let Some(cid) = cur {
        let Some(node) = dom.get(cid) else { break };
        if matches!(node.data, NodeData::Element(_)) {
            out.push(cid);
        }
        if !matches!(node.data, NodeData::Document | NodeData::ShadowRoot { .. }) {
            brute_collect_elements(dom, cid, out);
        }
        cur = node.next_sibling;
    }
}

fn brute_query(dom: &Dom, root: NodeId, sel: &str, first_only: bool) -> Vec<u32> {
    let list = parse_selector_list(sel).expect("valid fuzz selector");
    let scope_mode = match dom.get(root).map(|n| &n.data) {
        Some(NodeData::Element(_)) => ScopeMode::Element(root),
        Some(NodeData::Document) => ScopeMode::DocumentRoot,
        _ => ScopeMode::None,
    };
    let mut elems = Vec::new();
    brute_collect_elements(dom, root, &mut elems);
    let mut out = Vec::new();
    for nid in elems {
        if let Some(el) = DomElement::with_scope_mode(dom, nid, scope_mode)
            && matches_any(&el, &list)
        {
            out.push(nid.to_raw());
            if first_only {
                break;
            }
        }
    }
    out
}

fn is_ancestor_or_eq(dom: &Dom, maybe_anc: NodeId, mut cur: NodeId) -> bool {
    loop {
        if cur == maybe_anc {
            return true;
        }
        match dom.get(cur).and_then(|n| n.parent) {
            Some(p) => cur = p,
            None => return false,
        }
    }
}

#[test]
fn dom_query_index_randomized_differential_fuzz_250_steps() {
    let mut rng = Rng(0x5EED_C0DE_2027_0005);
    let mut dom = Dom::new();
    let html = mk_el(&mut dom, "html", &[]);
    let body = mk_el(&mut dom, "body", &[("id", "root-body")]);
    dom.append_child(NodeId::DOCUMENT, html);
    dom.append_child(html, body);

    let frag_a = dom.create_document_fragment();
    let frag_b = dom.create_document_fragment();
    let shadow_host = mk_el(&mut dom, "div", &[("id", "sh-host")]);
    dom.append_child(body, shadow_host);
    let shadow_root =
        dom.create_shadow_root(shadow_host, ShadowRootMode::Open, ShadowOptions::default());

    let tags = ["div", "span", "p", "section", "li"];
    let ids = ["a", "b", "c", "dup", "x-1", ""];
    let classes = [
        "alpha",
        "beta",
        "gamma",
        "alpha beta",
        "beta  gamma",
        "alpha beta gamma",
        "delta",
        "",
    ];
    let selectors = [
        "#dup",
        "#a",
        ".alpha",
        ".beta",
        "span",
        "div.alpha",
        "span#a",
        ".alpha.beta",
        "div .beta",
        "section > span.gamma",
    ];

    let mk_rand = |dom: &mut Dom, rng: &mut Rng| -> NodeId {
        let mut attrs = Vec::new();
        let (id_val, cls_val) = (ids[rng.range(ids.len())], classes[rng.range(classes.len())]);
        if !id_val.is_empty() {
            attrs.push(("id", id_val));
        }
        if !cls_val.is_empty() {
            attrs.push(("class", cls_val));
        }
        mk_el(dom, tags[rng.range(tags.len())], &attrs)
    };

    let mut pool: Vec<NodeId> = Vec::with_capacity(64);
    for _ in 0..24 {
        let el = mk_rand(&mut dom, &mut rng);
        let target = if pool.is_empty() || rng.range(3) == 0 {
            body
        } else {
            pool[rng.range(pool.len())]
        };
        dom.append_child(target, el);
        pool.push(el);
    }

    for step in 0..250 {
        match rng.range(7) {
            0 => {
                let child = pool[rng.range(pool.len())];
                let target = match rng.range(6) {
                    0 => body,
                    1 => frag_a,
                    2 => frag_b,
                    3 => shadow_root,
                    _ => pool[rng.range(pool.len())],
                };
                if !is_ancestor_or_eq(&dom, child, target) {
                    dom.append_child(target, child);
                }
            }
            1 => {
                let child = pool[rng.range(pool.len())];
                let parent = if rng.range(3) == 0 {
                    body
                } else {
                    pool[rng.range(pool.len())]
                };
                if !is_ancestor_or_eq(&dom, child, parent) {
                    let kids = dom.children(parent);
                    if let Some(&ref_child) = kids.get(rng.range(kids.len().max(1)))
                        && ref_child != child
                    {
                        dom.insert_before(parent, child, ref_child);
                    } else if kids.is_empty() {
                        dom.append_child(parent, child);
                    }
                }
            }
            2 => dom.detach(pool[rng.range(pool.len())]),
            3 => {
                let (nid, v) = (pool[rng.range(pool.len())], ids[rng.range(ids.len())]);
                set_attr(&mut dom, nid, "id", (!v.is_empty()).then_some(v));
            }
            4 => {
                let (nid, v) = (
                    pool[rng.range(pool.len())],
                    classes[rng.range(classes.len())],
                );
                set_attr(&mut dom, nid, "class", (!v.is_empty()).then_some(v));
            }
            5 if pool.len() < 60 => {
                let el = mk_rand(&mut dom, &mut rng);
                let target = match rng.range(4) {
                    0 => body,
                    1 => frag_a,
                    _ => pool[rng.range(pool.len())],
                };
                dom.append_child(target, el);
                pool.push(el);
            }
            _ => {
                let target = if rng.range(2) == 0 { body } else { frag_b };
                for fk in dom.children(frag_a) {
                    if !is_ancestor_or_eq(&dom, fk, target) {
                        dom.append_child(target, fk);
                    }
                }
            }
        }

        let sub = pool[step % pool.len()];
        let (mut doc_elems, mut frag_elems, mut sub_elems) = (Vec::new(), Vec::new(), Vec::new());
        brute_collect_elements(&dom, NodeId::DOCUMENT, &mut doc_elems);
        brute_collect_elements(&dom, frag_a, &mut frag_elems);
        brute_collect_elements(&dom, sub, &mut sub_elems);

        let attr_val = |n: NodeId, name: &str| -> Option<&str> {
            dom.get(n)?
                .as_element()?
                .attrs
                .iter()
                .find(|a| a.name.local.eq_ignore_ascii_case(name))
                .map(|a| a.value.as_str())
        };
        let find_id = |src: &[NodeId], q: &str| -> Option<NodeId> {
            (!q.is_empty())
                .then(|| src.iter().copied().find(|&n| attr_val(n, "id") == Some(q)))
                .flatten()
        };
        for &id_q in &ids {
            assert_eq!(
                dom.get_element_by_id(id_q),
                find_id(&doc_elems, id_q),
                "step {step} id={id_q:?}"
            );
            assert_eq!(
                dom.find_element_by_id_in_root(frag_a, id_q),
                find_id(&frag_elems, id_q),
                "step {step} frag id={id_q:?}"
            );
        }

        for &tag_q in &["div", "span", "DIV", "*"] {
            let by_tag = |src: &[NodeId]| -> Vec<NodeId> {
                src.iter()
                    .copied()
                    .filter(|&n| {
                        tag_q == "*"
                            || dom
                                .get(n)
                                .and_then(|x| x.as_element())
                                .is_some_and(|e| e.name.local.eq_ignore_ascii_case(tag_q))
                    })
                    .collect()
            };
            assert_eq!(
                dom.get_elements_by_tag_name(NodeId::DOCUMENT, tag_q),
                by_tag(&doc_elems),
                "step {step} doc tag={tag_q:?}"
            );
            assert_eq!(
                dom.get_elements_by_tag_name(sub, tag_q),
                by_tag(&sub_elems),
                "step {step} sub tag={tag_q:?}"
            );
        }

        for cls_q in [
            &["alpha"][..],
            &["alpha", "beta"][..],
            &["beta", "gamma"][..],
        ] {
            let by_cls = |src: &[NodeId]| -> Vec<NodeId> {
                src.iter()
                    .copied()
                    .filter(|&n| {
                        attr_val(n, "class").is_some_and(|c| {
                            cls_q
                                .iter()
                                .all(|w| c.split_ascii_whitespace().any(|t| t == *w))
                        })
                    })
                    .collect()
            };
            assert_eq!(
                dom.get_elements_by_class_names(NodeId::DOCUMENT, cls_q),
                by_cls(&doc_elems),
                "step {step} doc cls={cls_q:?}"
            );
            assert_eq!(
                dom.get_elements_by_class_names(sub, cls_q),
                by_cls(&sub_elems),
                "step {step} sub cls={cls_q:?}"
            );
        }

        for &sel in &selectors {
            for first_only in [true, false] {
                assert_eq!(
                    dom.query_selector_in_root_indexed(NodeId::DOCUMENT, sel, first_only)
                        .unwrap(),
                    brute_query(&dom, NodeId::DOCUMENT, sel, first_only),
                    "step {step} doc sel={sel:?} first={first_only}"
                );
                assert_eq!(
                    dom.query_selector_in_root_indexed(sub, sel, first_only)
                        .unwrap(),
                    brute_query(&dom, sub, sel, first_only),
                    "step {step} sub sel={sel:?} first={first_only}"
                );
            }
        }
    }
}
