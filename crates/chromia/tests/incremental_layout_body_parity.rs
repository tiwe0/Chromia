//! Regression & soundness parity suite for incremental layout on `<body>`
//! containers with out-of-flow (`position: absolute | fixed`) children and
//! scoped ancestor structural / sibling pseudo-class rules.

use std::collections::HashMap;

use chromia::css_selectors::parse_selector_list;
use chromia::dom::Dom;
use chromia::dom::node::{Attribute, NodeId, QualName};
use chromia::js_runtime::state::CachedRule;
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

fn make_rule(sel: &str, decls: &[(&str, &str)]) -> CachedRule {
    CachedRule {
        selector_str: sel.to_string(),
        selectors: parse_selector_list(sel).unwrap(),
        declarations: decls
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect::<HashMap<_, _>>(),
    }
}

fn set_attr(dom: &mut Dom, id: NodeId, name: &str, val: &str) {
    if let Some(el) = dom.get_mut(id).and_then(|n| n.as_element_mut()) {
        if let Some(a) = el
            .attrs
            .iter_mut()
            .find(|a| a.name.local.eq_ignore_ascii_case(name))
        {
            a.value = val.to_string();
        } else {
            el.attrs.push(Attribute {
                name: QualName::new(name),
                value: val.to_string(),
            });
        }
    }
}

fn make_doc_body(with_doctype: bool) -> (Dom, NodeId, NodeId) {
    let mut dom = Dom::new();
    if with_doctype {
        let doctype = dom.create_doctype("html".into(), String::new(), String::new());
        dom.append_child(NodeId::DOCUMENT, doctype);
    }
    let html = dom.create_element(QualName::new("html"), vec![]);
    dom.append_child(NodeId::DOCUMENT, html);
    let body = dom.create_element(QualName::new("body"), vec![]);
    dom.append_child(html, body);
    (dom, html, body)
}

fn mk_el(dom: &mut Dom, tag: &str, cls: &str) -> NodeId {
    let attrs = if cls.is_empty() {
        vec![]
    } else {
        vec![Attribute {
            name: QualName::new("class"),
            value: cls.into(),
        }]
    };
    dom.create_element(QualName::new(tag), attrs)
}

fn assert_parity(
    step: usize,
    dom: &Dom,
    index: &CompiledLayoutRuleIndex,
    nodes: &[NodeId],
    inc: &mut LayoutEngine,
) {
    inc.compute_for_root_with_index(dom, NodeId::DOCUMENT, index, 1);
    let mut fresh = LayoutEngine::new(inc.viewport());
    fresh.compute_for_root_with_index(dom, NodeId::DOCUMENT, index, 1);
    let metrics = |e: &LayoutEngine, nid: NodeId| {
        (
            e.computed_offset_width(nid),
            e.computed_offset_height(nid),
            e.computed_offset_top(nid),
            e.computed_offset_left(nid),
            e.computed_client_width(nid),
            e.computed_client_height(nid),
            e.computed_scroll_size(nid),
        )
    };
    for &nid in nodes {
        assert_eq!(
            (inc.has_layout_node(nid), inc.is_in_fixed_subtree(nid)),
            (fresh.has_layout_node(nid), fresh.is_in_fixed_subtree(nid)),
            "step {step} node {nid:?}: layout/fixed mismatch"
        );
        let r_inc = inc.computed_bounding_rect(nid);
        let r_ref = fresh.computed_bounding_rect(nid);
        assert!(
            (r_inc.x - r_ref.x).abs() < 1e-3
                && (r_inc.y - r_ref.y).abs() < 1e-3
                && (r_inc.width - r_ref.width).abs() < 1e-3
                && (r_inc.height - r_ref.height).abs() < 1e-3,
            "step {step} node {nid:?}: rect mismatch: inc={r_inc:?} fresh={r_ref:?}"
        );
        assert_eq!(
            metrics(inc, nid),
            metrics(&fresh, nid),
            "step {step} node {nid:?}: geometry/scroll mismatch"
        );
    }
}

#[test]
fn body_append_remove_probe_on_3000_node_dom_with_overlays_and_ancestor_rules_stays_incremental() {
    let rules = vec![
        make_rule("html, body", &[("margin", "0")]),
        make_rule("body.rel-body", &[("position", "relative")]),
        make_rule(
            ".fixed-header",
            &[
                ("position", "fixed"),
                ("top", "0"),
                ("left", "0"),
                ("width", "1280px"),
                ("height", "52px"),
            ],
        ),
        make_rule(
            ".abs-overlay",
            &[
                ("position", "absolute"),
                ("top", "16px"),
                ("right", "24px"),
                ("width", "240px"),
                ("height", "80px"),
            ],
        ),
        make_rule(
            ".abs-auto",
            &[
                ("position", "absolute"),
                ("width", "90px"),
                ("height", "20px"),
            ],
        ),
        make_rule(".section", &[("width", "800px"), ("padding", "4px")]),
        make_rule(".item", &[("width", "200px"), ("height", "18px")]),
        make_rule("li:first-child a", &[("padding-top", "6px")]),
        make_rule("tr:nth-child(2n) td", &[("width", "140px")]),
        make_rule(".card + .card .badge", &[("margin-left", "12px")]),
        make_rule(".menu-item:last-of-type span", &[("padding-bottom", "8px")]),
        make_rule(".box:empty", &[("height", "10px")]),
        make_rule(".hidden", &[("display", "none")]),
    ];
    let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
    let vp = Viewport::new(1280.0, 800.0);

    // Case 1: Positioned <body> (`has_non_direct_taffy_children == true`) +
    // direct `position: fixed` child + `<script>` + hidden child + 3,000+ nodes.
    for (rel_body, with_doctype) in [(true, true), (false, true), (true, false)] {
        let (mut dom, html, body) = make_doc_body(with_doctype);
        if rel_body {
            set_attr(&mut dom, body, "class", "rel-body");
        }
        let mut tracked = vec![NodeId::DOCUMENT, html, body];

        let script = mk_el(&mut dom, "script", "");
        dom.append_child(body, script);
        let fixed = mk_el(&mut dom, "header", "fixed-header");
        dom.append_child(body, fixed);
        tracked.push(fixed);

        let app = mk_el(&mut dom, "div", "app");
        dom.append_child(body, app);
        tracked.push(app);

        // Nested `position: absolute` (both explicit inset and `top: auto`)
        // inside static `.section` children -> non-direct Taffy children on
        // `body` when `rel_body == true`.
        for s in 0..60 {
            let sec = mk_el(&mut dom, "section", "section");
            dom.append_child(app, sec);
            if s % 15 == 0 {
                let ov = mk_el(&mut dom, "div", "abs-overlay");
                dom.append_child(sec, ov);
                let ov_auto = mk_el(&mut dom, "div", "abs-auto");
                dom.append_child(sec, ov_auto);
                tracked.push(ov);
                tracked.push(ov_auto);
            }
            for k in 0..50 {
                let item = mk_el(&mut dom, "div", "item");
                dom.append_child(sec, item);
                if s == 0 && k < 3 {
                    tracked.push(item);
                }
            }
        }
        // Also place a direct static wrapper under `body` containing an escaped
        // `position: absolute` grandchild (directly attached to `body` when `rel_body`).
        let direct_wrap = mk_el(&mut dom, "div", "section");
        let escaped_ov = mk_el(&mut dom, "div", "abs-overlay");
        let escaped_auto = mk_el(&mut dom, "div", "abs-auto");
        dom.append_child(direct_wrap, escaped_ov);
        dom.append_child(direct_wrap, escaped_auto);
        dom.append_child(body, direct_wrap);
        let hidden_tail = mk_el(&mut dom, "div", "hidden");
        dom.append_child(body, hidden_tail);
        tracked.extend([direct_wrap, escaped_ov, escaped_auto, hidden_tail]);
        assert!(
            dom.len() >= 3_000,
            "expected >= 3,000 nodes, got {}",
            dom.len()
        );

        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert_eq!(inc.full_rebuild_count(), 1);
        assert_eq!(inc.incremental_pass_count(), 0);

        // 1. `document.body.appendChild(probe)`
        let probe = mk_el(&mut dom, "div", "");
        set_attr(&mut dom, probe, "style", "width: 100px; height: 1px;");
        dom.append_child(body, probe);
        tracked.push(probe);
        inc.mark_children_dirty(body);
        assert_parity(1, &dom, &index, &tracked, &mut inc);
        assert_eq!(
            (inc.incremental_pass_count(), inc.full_rebuild_count()),
            (1, 1),
            "rel_body={rel_body} doctype={with_doctype}: appendChild(probe) must stay incremental"
        );

        // 2. Style mutation on probe (even with sibling + ancestor rules in stylesheet!)
        set_attr(&mut dom, probe, "style", "width: 120px; height: 24px;");
        inc.mark_node_style_dirty(probe);
        assert_parity(2, &dom, &index, &tracked, &mut inc);
        assert_eq!(
            (inc.incremental_pass_count(), inc.full_rebuild_count()),
            (2, 1),
            "rel_body={rel_body} doctype={with_doctype}: probe style edit must stay incremental"
        );

        // 3. `document.body.removeChild(probe)`
        dom.remove(probe);
        inc.mark_children_dirty(body);
        assert_parity(3, &dom, &index, &tracked, &mut inc);
        assert_eq!(
            (inc.incremental_pass_count(), inc.full_rebuild_count()),
            (3, 1),
            "rel_body={rel_body} doctype={with_doctype}: removeChild(probe) must stay incremental"
        );

        // 4. Quirks-mode `body` style mutation stays incremental too.
        set_attr(&mut dom, body, "style", "padding-top: 4px;");
        inc.mark_node_style_dirty(body);
        assert_parity(4, &dom, &index, &tracked, &mut inc);
        assert_eq!(
            (inc.incremental_pass_count(), inc.full_rebuild_count()),
            (4, 1),
            "rel_body={rel_body} doctype={with_doctype}: body style edit must stay incremental"
        );
    }
}

#[test]
fn negative_soundness_affected_ancestor_structural_and_sibling_rules_keep_exact_parity() {
    let vp = Viewport::new(800.0, 600.0);

    // 1. `.card:last-child .badge` on tail append AND tail remove.
    {
        let rules = vec![
            make_rule(".badge", &[("width", "40px"), ("height", "20px")]),
            make_rule(".card:last-child .badge", &[("width", "180px")]),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body(true);
        let c1 = mk_el(&mut dom, "div", "card");
        let b1 = mk_el(&mut dom, "span", "badge");
        dom.append_child(body, c1);
        dom.append_child(c1, b1);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert_eq!(inc.computed_offset_width(b1), 180.0);

        let c2 = mk_el(&mut dom, "div", "card");
        let b2 = mk_el(&mut dom, "span", "badge");
        dom.append_child(c2, b2);
        dom.append_child(body, c2);
        inc.mark_children_dirty(body);
        assert_parity(10, &dom, &index, &[html, body, c1, b1, c2, b2], &mut inc);
        assert_eq!(inc.computed_offset_width(b1), 40.0);
        assert_eq!(inc.computed_offset_width(b2), 180.0);

        dom.remove(c2);
        inc.mark_children_dirty(body);
        assert_parity(11, &dom, &index, &[html, body, c1, b1], &mut inc);
        assert_eq!(inc.computed_offset_width(b1), 180.0);
    }

    // 2. `li:first-child a` on prepend and removing hidden first sibling.
    {
        let rules = vec![
            make_rule("a", &[("width", "50px"), ("height", "20px")]),
            make_rule("li:first-child a", &[("width", "210px")]),
            make_rule(".hidden", &[("display", "none")]),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body(true);
        let ul = mk_el(&mut dom, "ul", "");
        let li1 = mk_el(&mut dom, "li", "");
        let a1 = mk_el(&mut dom, "a", "");
        dom.append_child(body, ul);
        dom.append_child(ul, li1);
        dom.append_child(li1, a1);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert_eq!(inc.computed_offset_width(a1), 210.0);

        let hidden_li = mk_el(&mut dom, "li", "hidden");
        dom.insert_before(ul, hidden_li, li1);
        inc.mark_children_dirty(ul);
        assert_parity(
            20,
            &dom,
            &index,
            &[html, body, ul, hidden_li, li1, a1],
            &mut inc,
        );
        assert_eq!(inc.computed_offset_width(a1), 50.0);

        // Removing the `display: none` first child makes `li1` `:first-child` again!
        dom.remove(hidden_li);
        inc.mark_children_dirty(ul);
        assert_parity(21, &dom, &index, &[html, body, ul, li1, a1], &mut inc);
        assert_eq!(inc.computed_offset_width(a1), 210.0);
    }

    // 3. `.a:last-of-type + .b .desc` AND `.a:is(:last-of-type) + .b .desc`
    // on tail append of another matching-tag sibling after `.b`.
    for sel in [
        ".a:last-of-type + .b .desc",
        ".a:is(:last-of-type) + .b .desc",
    ] {
        let rules = vec![
            make_rule(".desc", &[("width", "30px"), ("height", "15px")]),
            make_rule(sel, &[("width", "240px")]),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body(true);
        let a = mk_el(&mut dom, "span", "a");
        let b = mk_el(&mut dom, "div", "b");
        let desc = mk_el(&mut dom, "em", "desc");
        dom.append_child(body, a);
        dom.append_child(body, b);
        dom.append_child(b, desc);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert_eq!(inc.computed_offset_width(desc), 240.0);

        let tail_span = mk_el(&mut dom, "span", "");
        dom.append_child(body, tail_span);
        inc.mark_children_dirty(body);
        assert_parity(
            30,
            &dom,
            &index,
            &[html, body, a, b, desc, tail_span],
            &mut inc,
        );
        assert_eq!(inc.computed_offset_width(desc), 30.0);
    }

    // 4. `.outer :is(.bar:first-child .inner) a` where `.bar` sits ABOVE `.outer`.
    {
        let rules = vec![
            make_rule("a", &[("width", "40px"), ("height", "20px")]),
            make_rule(
                ".outer :is(.bar:first-child .inner) a",
                &[("width", "220px")],
            ),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body(true);
        let bar = mk_el(&mut dom, "div", "bar");
        let outer = mk_el(&mut dom, "div", "outer");
        let inner = mk_el(&mut dom, "div", "inner");
        let link = mk_el(&mut dom, "a", "");
        dom.append_child(body, bar);
        dom.append_child(bar, outer);
        dom.append_child(outer, inner);
        dom.append_child(inner, link);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert_eq!(inc.computed_offset_width(link), 220.0);

        let pre = mk_el(&mut dom, "div", "");
        dom.insert_before(body, pre, bar);
        inc.mark_children_dirty(body);
        assert_parity(
            40,
            &dom,
            &index,
            &[html, body, pre, bar, outer, inner, link],
            &mut inc,
        );
        assert_eq!(inc.computed_offset_width(link), 40.0);
    }

    // 5. Stage 3 sibling class edit AND hidden-sibling class edit with `.flag + .card .badge`.
    for start_hidden in [false, true] {
        let rules = vec![
            make_rule(".hidden", &[("display", "none")]),
            make_rule(".badge", &[("width", "35px"), ("height", "16px")]),
            make_rule(".flag + .card .badge", &[("width", "195px")]),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body(true);
        let sib = mk_el(
            &mut dom,
            "div",
            if start_hidden { "hidden" } else { "idle" },
        );
        let card = mk_el(&mut dom, "div", "card");
        let badge = mk_el(&mut dom, "span", "badge");
        dom.append_child(body, sib);
        dom.append_child(body, card);
        dom.append_child(card, badge);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert_eq!(inc.computed_offset_width(badge), 35.0);

        // Even staying `display: none` while adding `.flag` must invalidate `.card .badge`!
        set_attr(
            &mut dom,
            sib,
            "class",
            if start_hidden { "hidden flag" } else { "flag" },
        );
        inc.mark_node_style_dirty(sib);
        assert_parity(50, &dom, &index, &[html, body, sib, card, badge], &mut inc);
        assert_eq!(inc.computed_offset_width(badge), 195.0);
    }

    // 6. `div:only-of-type .inner` on BOTH prepend AND tail append.
    for prepend in [false, true] {
        let rules = vec![
            make_rule(".inner", &[("width", "40px"), ("height", "18px")]),
            make_rule("div:only-of-type .inner", &[("width", "250px")]),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body(true);
        let d1 = mk_el(&mut dom, "div", "");
        let inner = mk_el(&mut dom, "span", "inner");
        dom.append_child(body, d1);
        dom.append_child(d1, inner);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert_eq!(inc.computed_offset_width(inner), 250.0);

        let d2 = mk_el(&mut dom, "div", "");
        if prepend {
            dom.insert_before(body, d2, d1);
        } else {
            dom.append_child(body, d2);
        }
        inc.mark_children_dirty(body);
        assert_parity(60, &dom, &index, &[html, body, d1, inner, d2], &mut inc);
        assert_eq!(inc.computed_offset_width(inner), 40.0);
    }

    // 7. Removing a direct child containing an escaped `position: absolute` grandchild.
    {
        let rules = vec![
            make_rule("body", &[("position", "relative"), ("margin", "0")]),
            make_rule(
                ".ov",
                &[
                    ("position", "absolute"),
                    ("top", "10px"),
                    ("left", "10px"),
                    ("width", "120px"),
                    ("height", "90px"),
                ],
            ),
            make_rule(".blk", &[("width", "200px"), ("height", "40px")]),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body(true);
        let wrap = mk_el(&mut dom, "div", "blk");
        let ov = mk_el(&mut dom, "div", "ov");
        let keep = mk_el(&mut dom, "div", "blk");
        dom.append_child(wrap, ov);
        dom.append_child(body, wrap);
        dom.append_child(body, keep);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert!(inc.has_layout_node(ov));

        dom.remove(wrap);
        inc.mark_children_dirty(body);
        assert_parity(70, &dom, &index, &[html, body, wrap, ov, keep], &mut inc);
        assert!(!inc.has_layout_node(ov));
    }
}

#[test]
fn positioned_body_oof_top_auto_and_ancestor_rules_120_step_differential_fuzz() {
    let rules = vec![
        make_rule("html", &[("margin", "0")]),
        make_rule("body", &[("position", "relative"), ("margin", "0")]),
        make_rule(".blk", &[("width", "400px"), ("height", "28px")]),
        make_rule(
            ".ov-fixed",
            &[
                ("position", "fixed"),
                ("top", "8px"),
                ("left", "12px"),
                ("width", "80px"),
                ("height", "30px"),
            ],
        ),
        make_rule(
            ".ov-abs-auto",
            &[
                ("position", "absolute"),
                ("width", "60px"),
                ("height", "22px"),
            ],
        ),
        make_rule(
            ".ov-abs-inset",
            &[
                ("position", "absolute"),
                ("top", "4px"),
                ("left", "140px"),
                ("width", "70px"),
                ("height", "25px"),
            ],
        ),
        make_rule("li:first-child a", &[("width", "110px")]),
        make_rule("li:last-child a", &[("height", "26px")]),
        make_rule(".card + .card .badge", &[("margin-top", "6px")]),
        make_rule(".item:last-child", &[("padding-bottom", "5px")]),
        make_rule(".flag + .blk", &[("width", "320px")]),
        make_rule(".box:empty", &[("height", "12px")]),
    ];
    let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
    let vp = Viewport::new(1024.0, 768.0);
    let (mut dom, html, body) = make_doc_body(true);

    let mut tracked = vec![NodeId::DOCUMENT, html, body];
    let mut blocks: Vec<NodeId> = Vec::new();
    let mut probes: Vec<NodeId> = Vec::new();

    let fixed = mk_el(&mut dom, "div", "ov-fixed");
    dom.append_child(body, fixed);
    tracked.push(fixed);

    for i in 0..8 {
        let blk = mk_el(&mut dom, "div", "blk");
        dom.append_child(body, blk);
        if i % 3 == 0 {
            let ov = mk_el(
                &mut dom,
                "div",
                if i % 2 == 0 {
                    "ov-abs-auto"
                } else {
                    "ov-abs-inset"
                },
            );
            dom.append_child(blk, ov);
            tracked.push(ov);
        }
        blocks.push(blk);
        tracked.push(blk);
    }

    let mut inc = LayoutEngine::new(vp);
    inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);

    let mut rng = Rng(0x1a2b_3c4d_5e6f_7788);
    for step in 0..120 {
        match rng.range(100) {
            0..=34 => {
                // Tail append probe to `body` (with OOF non-direct children!).
                let p = mk_el(&mut dom, "div", "blk item");
                set_attr(
                    &mut dom,
                    p,
                    "style",
                    &format!("height: {}px;", 12 + rng.range(40)),
                );
                dom.append_child(body, p);
                probes.push(p);
                tracked.push(p);
                inc.mark_children_dirty(body);
            }
            35..=54 => {
                // Remove a previously appended probe from `body`.
                if !probes.is_empty() {
                    let idx = rng.range(probes.len());
                    let p = probes.remove(idx);
                    dom.remove(p);
                    inc.mark_children_dirty(body);
                }
            }
            55..=69 => {
                // Insert a new block before an existing block (tests `ov-abs-auto`
                // static_position preservation!).
                let target = blocks[rng.range(blocks.len())];
                if dom.get(target).and_then(|n| n.parent) == Some(body) {
                    let p = mk_el(&mut dom, "div", "blk item");
                    dom.insert_before(body, p, target);
                    probes.push(p);
                    tracked.push(p);
                    inc.mark_children_dirty(body);
                }
            }
            70..=89 => {
                // Inline style edit on a block or probe.
                let pool = if !probes.is_empty() && rng.range(2) == 0 {
                    &probes
                } else {
                    &blocks
                };
                let nid = pool[rng.range(pool.len())];
                set_attr(
                    &mut dom,
                    nid,
                    "style",
                    &format!("height: {}px;", 18 + rng.range(50)),
                );
                inc.mark_node_style_dirty(nid);
            }
            _ => {
                // Toggle `.flag` on a block (exercises sibling restyle on OOF body).
                let nid = blocks[rng.range(blocks.len())];
                let cls = if rng.range(2) == 0 { "blk flag" } else { "blk" };
                set_attr(&mut dom, nid, "class", cls);
                inc.mark_node_style_dirty(nid);
            }
        }
        assert_parity(step, &dom, &index, &tracked, &mut inc);
    }

    assert!(
        inc.incremental_pass_count() >= 100,
        "expected >= 100 incremental passes on OOF positioned body fuzz, got inc={} full={}",
        inc.incremental_pass_count(),
        inc.full_rebuild_count()
    );
}
