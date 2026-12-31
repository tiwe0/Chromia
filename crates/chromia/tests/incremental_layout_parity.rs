//! Differential parity & 20,000-node mega-DOM benchmarks for Wave 3
//! persistent `BudgetedLayoutTree` + dirty-subtree incremental restyle.

use std::collections::HashMap;
use std::time::Instant;

use chromia::css_selectors::parse_selector_list;
use chromia::dom::Dom;
use chromia::dom::node::{Attribute, NodeData, NodeId, QualName};
use chromia::js_runtime::state::CachedRule;
use chromia::layout::{CompiledLayoutRuleIndex, LayoutEngine, Viewport};

/// Deterministic xorshift64 PRNG (zero extra crate dependencies).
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

fn remove_attr(dom: &mut Dom, id: NodeId, name: &str) {
    if let Some(el) = dom.get_mut(id).and_then(|n| n.as_element_mut()) {
        el.attrs
            .retain(|a| !a.name.local.eq_ignore_ascii_case(name));
    }
}

fn assert_full_engine_parity(
    step: usize,
    nodes: &[NodeId],
    inc: &LayoutEngine,
    fresh: &LayoutEngine,
) {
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
            "step {step} node {nid:?}: layout/fixed flags mismatch"
        );
        let r_inc = inc.computed_bounding_rect(nid);
        let r_ref = fresh.computed_bounding_rect(nid);
        assert!(
            (r_inc.x - r_ref.x).abs() < 1e-3
                && (r_inc.y - r_ref.y).abs() < 1e-3
                && (r_inc.width - r_ref.width).abs() < 1e-3
                && (r_inc.height - r_ref.height).abs() < 1e-3,
            "step {step} node {nid:?}: bounding rect mismatch: inc={r_inc:?} vs fresh={r_ref:?}"
        );
        assert_eq!(
            metrics(inc, nid),
            metrics(fresh, nid),
            "step {step} node {nid:?}: geometry/scroll mismatch"
        );
    }
}

#[test]
fn deterministic_260_mutation_differential_fuzz_matches_fresh_rebuild_100_percent() {
    let rules = vec![
        make_rule("html, body", &[("margin", "0")]),
        make_rule(
            ".feed",
            &[
                ("display", "flex"),
                ("flex-direction", "column"),
                ("width", "640px"),
            ],
        ),
        make_rule(
            ".card",
            &[
                ("display", "flex"),
                ("flex-direction", "column"),
                ("width", "600px"),
                ("padding", "6px"),
                ("border", "1px solid #000"),
            ],
        ),
        make_rule(".row", &[("display", "flex"), ("flex-direction", "row")]),
        make_rule(".item", &[("width", "120px"), ("height", "24px")]),
        make_rule(".item:first-child", &[("padding-top", "4px")]),
        make_rule(".item:last-child", &[("padding-bottom", "6px")]),
        make_rule(".item:nth-child(2n)", &[("margin-left", "10px")]),
        make_rule(".flag + .item", &[("width", "150px")]),
        make_rule(".flag ~ .item", &[("margin-top", "3px")]),
        make_rule(".box:empty", &[("height", "12px"), ("width", "40px")]),
        make_rule(
            r#"[data-truncated="1"] > :has([data-popup-open])"#,
            &[("width", "220px")],
        ),
        make_rule(r":is(.\*\:flex-1 > *)", &[("flex-grow", "1")]),
        make_rule(
            r":where(.space-y-2 > :not(:last-child))",
            &[("margin-bottom", "8px")],
        ),
        make_rule(
            ".x-commerce :not(:where(.not-x-commerce, .not-x-commerce *))",
            &[("padding-right", "14px")],
        ),
        make_rule(r#"[dir="rtl"] *"#, &[("padding-left", "9px")]),
        make_rule(".hidden", &[("display", "none")]),
        make_rule(".clip", &[("overflow", "hidden"), ("height", "40px")]),
        make_rule(".rel", &[("position", "relative")]),
        make_rule(
            ".abs",
            &[("position", "absolute"), ("top", "5px"), ("left", "7px")],
        ),
        make_rule(
            ".fix",
            &[("position", "fixed"), ("top", "12px"), ("left", "15px")],
        ),
        make_rule("#special", &[("height", "55px")]),
    ];
    let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
    let vp = Viewport::new(1280.0, 800.0);

    // Build initial realistic DOM tree with doctype, feed, cards, rows, items, text.
    let (mut dom, html, body) = make_doc_body();
    set_attr(&mut dom, html, "dir", "ltr");
    let feed = mk_el(&mut dom, "main", "feed space-y-2");
    dom.append_child(body, feed);

    let mut containers: Vec<NodeId> = vec![feed];
    let mut leaves: Vec<NodeId> = Vec::new();
    let mut texts: Vec<NodeId> = Vec::new();
    let mut all_nodes: Vec<NodeId> = vec![NodeId::DOCUMENT, html, body, feed];

    for c in 0..10 {
        let card = mk_el(
            &mut dom,
            "article",
            if c == 0 { "card rel" } else { "card" },
        );
        dom.append_child(feed, card);
        containers.push(card);
        all_nodes.push(card);

        let row = mk_el(
            &mut dom,
            "div",
            if c % 3 == 0 { "row *:flex-1" } else { "row" },
        );
        dom.append_child(card, row);
        containers.push(row);
        all_nodes.push(row);

        for k in 0..4 {
            let item = mk_el(&mut dom, "div", "item box");
            dom.append_child(row, item);
            leaves.push(item);
            all_nodes.push(item);
            if k % 2 == 0 {
                let txt = dom.create_text(format!("txt-{c}-{k}"));
                dom.append_child(item, txt);
                texts.push(txt);
                all_nodes.push(txt);
            }
        }
    }

    let mut inc = LayoutEngine::new(vp);
    inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);

    let mut rng = Rng(0x5eed_cafe_1234_9876);
    for step in 0..260 {
        let op = rng.range(100);
        if op < 24 {
            // Inline style edit on a leaf element (hot path!).
            let nid = leaves[rng.range(leaves.len())];
            let h = 16 + rng.range(60);
            let w = 80 + rng.range(140);
            let style = match rng.range(5) {
                0 => format!("width: {w}px; height: {h}px;"),
                1 => format!("height: {h}px; padding: 4px;"),
                2 => format!("width: {w}px; margin-top: {}px;", rng.range(12)),
                3 => format!("height: {h}px; overflow: hidden;"),
                _ => format!("width: {w}px; height: {h}px; overflow: visible;"),
            };
            set_attr(&mut dom, nid, "style", &style);
            inc.mark_node_style_dirty(nid);
        } else if op < 42 {
            // Text content edit on a Text node.
            let tid = texts[rng.range(texts.len())];
            if let Some(node) = dom.get_mut(tid)
                && let NodeData::Text(s) = &mut node.data
            {
                *s = match rng.range(4) {
                    0 => String::new(),
                    1 => "hi".into(),
                    2 => "longer timeline snippet here".into(),
                    _ => format!("step-{step}"),
                };
            }
            inc.mark_node_style_dirty(tid);
        } else if op < 58 {
            // Append a new child leaf or card under a container.
            let parent = containers[rng.range(containers.len())];
            let is_card = parent == feed;
            let cls = if is_card { "card" } else { "item box" };
            let child = mk_el(&mut dom, "div", cls);
            set_attr(
                &mut dom,
                child,
                "style",
                &format!("height: {}px;", 20 + rng.range(30)),
            );
            dom.append_child(parent, child);
            all_nodes.push(child);
            if is_card {
                containers.push(child);
            } else {
                leaves.push(child);
            }
            inc.mark_children_dirty(parent);
        } else if op < 68 {
            // insertBefore at start or middle of a container.
            let parent = containers[rng.range(containers.len())];
            let kids = dom.children(parent);
            if !kids.is_empty() {
                let reference = kids[rng.range(kids.len())];
                let child = mk_el(&mut dom, "div", "item box");
                dom.insert_before(parent, child, reference);
                leaves.push(child);
                all_nodes.push(child);
                inc.mark_children_dirty(parent);
            }
        } else if op < 76 {
            // removeChild from a container with >= 2 children.
            let parent = containers[rng.range(containers.len())];
            let kids = dom.children(parent);
            if kids.len() >= 2 {
                let victim = kids[rng.range(kids.len())];
                if victim != feed {
                    dom.remove(victim);
                    inc.mark_children_dirty(parent);
                }
            }
        } else if op < 82 {
            // replaceChild inside a container.
            let parent = containers[rng.range(containers.len())];
            let kids = dom.children(parent);
            if !kids.is_empty() {
                let old = kids[rng.range(kids.len())];
                let replacement = mk_el(&mut dom, "div", "item box");
                dom.insert_before(parent, replacement, old);
                dom.remove(old);
                leaves.push(replacement);
                all_nodes.push(replacement);
                inc.mark_children_dirty(parent);
            }
        } else if op < 90 {
            // Class / id / display:none / overflow toggles on a leaf.
            let nid = leaves[rng.range(leaves.len())];
            match rng.range(6) {
                0 => set_attr(&mut dom, nid, "class", "item box hidden"),
                1 => set_attr(&mut dom, nid, "class", "item box"),
                2 => set_attr(&mut dom, nid, "class", "item box flag"),
                3 => set_attr(&mut dom, nid, "class", "item box clip"),
                4 => set_attr(&mut dom, nid, "id", "special"),
                _ => remove_attr(&mut dom, nid, "id"),
            }
            inc.mark_node_style_dirty(nid);
        } else if op < 96 {
            // Position static/relative/absolute/fixed toggle (tests escalation soundness!).
            let nid = leaves[rng.range(leaves.len())];
            let cls = match rng.range(4) {
                0 => "item box",
                1 => "item box rel",
                2 => "item box abs",
                _ => "item box fix",
            };
            set_attr(&mut dom, nid, "class", cls);
            inc.mark_node_style_dirty(nid);
        } else {
            // Ancestor dir=rtl / .x-commerce / [data-truncated] + :has([data-popup-open]) toggle.
            let target = containers[rng.range(containers.len())];
            match rng.range(4) {
                0 => set_attr(&mut dom, target, "dir", "rtl"),
                1 => set_attr(&mut dom, target, "dir", "ltr"),
                2 => {
                    set_attr(&mut dom, target, "class", "card x-commerce");
                }
                _ => {
                    set_attr(&mut dom, target, "data-truncated", "1");
                    let kids = dom.children(target);
                    if let Some(&k0) = kids.first() {
                        set_attr(&mut dom, k0, "data-popup-open", "1");
                        inc.mark_node_style_dirty(k0);
                    }
                }
            }
            inc.mark_node_style_dirty(target);
        }

        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);

        let mut fresh = LayoutEngine::new(vp);
        fresh.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert_full_engine_parity(step, &all_nodes, &inc, &fresh);
    }

    assert!(
        inc.incremental_pass_count() > 150,
        "expected > 150 genuine incremental passes across 260 mutations, got inc={} full={}",
        inc.incremental_pass_count(),
        inc.full_rebuild_count()
    );
}

#[test]
fn mega_dom_20000_nodes_incremental_append_remove_and_style_parity_and_speedup() {
    let mut rules: Vec<CachedRule> = vec![
        make_rule("html, body", &[("margin", "0")]),
        make_rule(
            "#feed",
            &[
                ("display", "flex"),
                ("flex-direction", "column"),
                ("width", "640px"),
            ],
        ),
        make_rule(
            ".tweet",
            &[
                ("display", "flex"),
                ("flex-direction", "column"),
                ("width", "600px"),
                ("padding", "8px"),
            ],
        ),
        make_rule(".tw-row", &[("display", "flex"), ("flex-direction", "row")]),
        make_rule(".tw-cell", &[("width", "40px"), ("height", "16px")]),
        make_rule(r":is(.\*\:flex-1 > *)", &[("flex-grow", "1")]),
        make_rule(
            ".x-commerce :not(:where(.not-x-commerce, .not-x-commerce *))",
            &[("padding-right", "12px")],
        ),
        make_rule(r#"[dir="rtl"] *"#, &[("padding-left", "10px")]),
    ];
    for i in 0..400 {
        rules.push(make_rule(&format!(".r-tw-{i}"), &[("margin-top", "1px")]));
    }
    let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
    let vp = Viewport::new(1280.0, 800.0);

    // 400 tweet cards × 50 nodes each = 20,000+ DOM nodes!
    let (mut dom, html, body) = make_doc_body();
    let feed = mk_el(&mut dom, "main", "");
    set_attr(&mut dom, feed, "id", "feed");
    dom.append_child(body, feed);

    let build_tweet = |dom: &mut Dom, t: usize| -> (NodeId, NodeId) {
        let card = mk_el(dom, "article", &format!("tweet r-tw-{}", t % 400));
        let mut first_cell = card;
        // 7 rows × (1 row + 6 cells = 7 nodes) = 49 + 1 card = 50 nodes/card
        for r in 0..7 {
            let row = mk_el(dom, "div", "tw-row");
            dom.append_child(card, row);
            for k in 0..6 {
                let cell = mk_el(dom, "div", &format!("tw-cell r-tw-{}", (t + r + k) % 400));
                dom.append_child(row, cell);
                if r == 0 && k == 0 {
                    first_cell = cell;
                }
            }
        }
        (card, first_cell)
    };

    let mut cards = Vec::with_capacity(405);
    let mut sample_cells = Vec::with_capacity(405);
    for t in 0..400 {
        let (card, cell) = build_tweet(&mut dom, t);
        dom.append_child(feed, card);
        cards.push(card);
        sample_cells.push(cell);
    }
    assert!(
        dom.len() >= 20_000,
        "expected >= 20,000 DOM nodes, got {}",
        dom.len()
    );

    let mut engine = LayoutEngine::new(vp);
    let t_full = Instant::now();
    engine.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
    let full_dur = t_full.elapsed();
    let full_steps = engine.last_layout_steps();
    assert_eq!(engine.full_rebuild_count(), 1);
    assert_eq!(engine.incremental_pass_count(), 0);

    // 1. Append 1 new 50-node tweet card incrementally.
    let (new_card, new_cell) = build_tweet(&mut dom, 400);
    dom.append_child(feed, new_card);
    cards.push(new_card);
    sample_cells.push(new_cell);
    engine.mark_children_dirty(feed);

    let t_inc_append = Instant::now();
    engine.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
    let inc_append_dur = t_inc_append.elapsed();
    let inc_append_steps = engine.last_layout_steps();
    assert_eq!(
        engine.incremental_pass_count(),
        1,
        "expected incremental pass on 20k-node append (full_steps={full_steps}, full_dur={full_dur:?}, inc_steps={inc_append_steps}, inc_dur={inc_append_dur:?}, full_rebuilds={})",
        engine.full_rebuild_count()
    );
    assert_eq!(engine.full_rebuild_count(), 1);

    // 2. Edit inline style on card[0]'s first cell incrementally.
    set_attr(
        &mut dom,
        sample_cells[0],
        "style",
        "height: 66px; width: 120px;",
    );
    engine.mark_node_style_dirty(sample_cells[0]);
    let t_inc_style = Instant::now();
    engine.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
    let inc_style_dur = t_inc_style.elapsed();
    let inc_style_steps = engine.last_layout_steps();
    assert_eq!(engine.incremental_pass_count(), 2);

    // 3. Remove card[1] incrementally.
    let removed = cards.remove(1);
    dom.remove(removed);
    engine.mark_children_dirty(feed);
    engine.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
    assert_eq!(engine.incremental_pass_count(), 3);
    assert_eq!(engine.full_rebuild_count(), 1);

    // Verify 100% pixel parity against a fresh 20,000-node full rebuild!
    let mut fresh = LayoutEngine::new(vp);
    fresh.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
    let check_nodes: Vec<NodeId> = [NodeId::DOCUMENT, html, body, feed]
        .into_iter()
        .chain(cards.iter().copied())
        .chain(sample_cells.iter().copied())
        .collect();
    assert_full_engine_parity(999, &check_nodes, &engine, &fresh);

    // Verify dramatic step reduction vs full 20,000-node rebuild!
    assert!(
        inc_append_steps * 10 < full_steps,
        "expected >10x fewer Taffy steps on 20k-node append: inc={inc_append_steps} vs full={full_steps} (dur {inc_append_dur:?} vs {full_dur:?})"
    );
    assert!(
        inc_style_steps * 20 < full_steps,
        "expected >20x fewer Taffy steps on 20k-node style edit: inc={inc_style_steps} vs full={full_steps} (dur {inc_style_dur:?} vs {full_dur:?})"
    );
}

fn make_doc_body() -> (Dom, NodeId, NodeId) {
    let mut dom = Dom::new();
    let doctype = dom.create_doctype("html".into(), String::new(), String::new());
    dom.append_child(NodeId::DOCUMENT, doctype);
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

fn check_parity(
    step: usize,
    dom: &Dom,
    index: &CompiledLayoutRuleIndex,
    nodes: &[NodeId],
    inc: &mut LayoutEngine,
) {
    inc.compute_for_root_with_index(dom, NodeId::DOCUMENT, index, 1);
    let mut fresh = LayoutEngine::new(inc.viewport());
    fresh.compute_for_root_with_index(dom, NodeId::DOCUMENT, index, 1);
    assert_full_engine_parity(step, nodes, inc, &fresh);
}

#[test]
fn p1_regression_hidden_child_sibling_ancestor_pseudo_has_and_empty_invalidation() {
    let vp = Viewport::new(800.0, 600.0);

    // P1 #1: Parent class toggle reveals an initially `display: none` child (`direct_dom_children` empty).
    {
        let rules = vec![
            make_rule(".child", &[("display", "none")]),
            make_rule(
                ".open .child",
                &[("display", "block"), ("width", "100px"), ("height", "30px")],
            ),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body();
        let parent = mk_el(&mut dom, "div", "wrap");
        let child = mk_el(&mut dom, "div", "child");
        dom.append_child(body, parent);
        dom.append_child(parent, child);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert!(!inc.has_layout_node(child));
        set_attr(&mut dom, parent, "class", "wrap open");
        inc.mark_node_style_dirty(parent);
        check_parity(1, &dom, &index, &[html, body, parent, child], &mut inc);
        assert_eq!(inc.computed_offset_width(child), 100.0);
    }

    // P1 #2: Sibling rule `.toggle + .panel` reveals an initially `display: none` following sibling.
    {
        let rules = vec![
            make_rule(".panel", &[("display", "none")]),
            make_rule(
                ".toggle + .panel",
                &[("display", "block"), ("width", "200px"), ("height", "40px")],
            ),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body();
        let btn = mk_el(&mut dom, "div", "btn");
        let panel = mk_el(&mut dom, "div", "panel");
        dom.append_child(body, btn);
        dom.append_child(body, panel);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert!(!inc.has_layout_node(panel));
        set_attr(&mut dom, btn, "class", "btn toggle");
        inc.mark_node_style_dirty(btn);
        check_parity(2, &dom, &index, &[html, body, btn, panel], &mut inc);
        assert_eq!(inc.computed_offset_width(panel), 200.0);
    }

    // P1 #3: Ancestor structural pseudo `.card:first-child .badge` reveals hidden descendant when c1 removed.
    {
        let rules = vec![
            make_rule(".badge", &[("display", "none")]),
            make_rule(
                ".card:first-child .badge",
                &[("display", "block"), ("width", "80px"), ("height", "20px")],
            ),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body();
        let feed = mk_el(&mut dom, "div", "feed");
        let c1 = mk_el(&mut dom, "div", "card");
        let c2 = mk_el(&mut dom, "div", "card");
        let badge = mk_el(&mut dom, "span", "badge");
        dom.append_child(body, feed);
        dom.append_child(feed, c1);
        dom.append_child(feed, c2);
        dom.append_child(c2, badge);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert!(!inc.has_layout_node(badge));
        dom.remove(c1);
        inc.mark_children_dirty(feed);
        check_parity(3, &dom, &index, &[html, body, feed, c2, badge], &mut inc);
        assert_eq!(inc.computed_offset_width(badge), 80.0);
    }

    // P1 #4A/B: Anchor-positioned `:has(...)` (`.card:has(.badge) .title` and `.a:has(.c) + .b`).
    {
        let rules = vec![
            make_rule(".title", &[("width", "100px"), ("height", "20px")]),
            make_rule(".card:has(.badge) .title", &[("width", "300px")]),
            make_rule(".b", &[("width", "50px"), ("height", "20px")]),
            make_rule(".a:has(.c) + .b", &[("width", "260px")]),
            make_rule(".unrelated .desc", &[("width", "175px")]),
            make_rule(".unrelated > *", &[("height", "33px")]),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body();
        let card = mk_el(&mut dom, "div", "card");
        let slot = mk_el(&mut dom, "div", "slot");
        let title = mk_el(&mut dom, "div", "title");
        let a = mk_el(&mut dom, "div", "a");
        let b = mk_el(&mut dom, "div", "b");
        let unrelated = mk_el(&mut dom, "div", "unrelated");
        dom.append_child(body, card);
        dom.append_child(card, slot);
        dom.append_child(card, title);
        dom.append_child(body, a);
        dom.append_child(body, b);
        dom.append_child(body, unrelated);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);

        // Unrelated mutation + first-child append into initially-empty `.unrelated` stay incremental
        // AND inherit both `.unrelated .desc` (`self_mask`) and `.unrelated > *` (`child_parent_cands`).
        let desc = mk_el(&mut dom, "div", "desc");
        dom.append_child(unrelated, desc);
        inc.mark_children_dirty(unrelated);
        check_parity(
            40,
            &dom,
            &index,
            &[html, body, card, slot, title, a, b, unrelated, desc],
            &mut inc,
        );
        assert_eq!(inc.incremental_pass_count(), 1);
        assert_eq!(
            (
                inc.computed_offset_width(desc),
                inc.computed_offset_height(desc)
            ),
            (175.0, 33.0)
        );

        let badge = mk_el(&mut dom, "span", "badge");
        dom.append_child(slot, badge);
        inc.mark_children_dirty(slot);
        check_parity(
            41,
            &dom,
            &index,
            &[html, body, card, slot, title, badge, a, b],
            &mut inc,
        );
        assert_eq!(inc.computed_offset_width(title), 300.0);

        let c_el = mk_el(&mut dom, "span", "c");
        dom.append_child(a, c_el);
        inc.mark_children_dirty(a);
        check_parity(
            42,
            &dom,
            &index,
            &[html, body, card, slot, title, a, c_el, b],
            &mut inc,
        );
        assert_eq!(inc.computed_offset_width(b), 260.0);
    }

    // P1 #5: Hidden `.modal` revealed by `.modal:has(.ready)` via inner class edit OR child append.
    for via_append in [false, true] {
        let rules = vec![
            make_rule(".modal", &[("display", "none")]),
            make_rule(
                ".modal:has(.ready)",
                &[("display", "block"), ("width", "300px"), ("height", "50px")],
            ),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body();
        let root = mk_el(&mut dom, "div", "root");
        let modal = mk_el(&mut dom, "div", "modal");
        let inner = mk_el(&mut dom, "div", "inner");
        dom.append_child(body, root);
        dom.append_child(root, modal);
        dom.append_child(modal, inner);
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert!(!inc.has_layout_node(modal));
        if via_append {
            let ready = mk_el(&mut dom, "span", "ready");
            dom.append_child(modal, ready);
            inc.mark_children_dirty(modal);
            check_parity(
                51,
                &dom,
                &index,
                &[html, body, root, modal, inner, ready],
                &mut inc,
            );
        } else {
            set_attr(&mut dom, inner, "class", "inner ready");
            inc.mark_node_style_dirty(inner);
            check_parity(
                50,
                &dom,
                &index,
                &[html, body, root, modal, inner],
                &mut inc,
            );
        }
        assert_eq!(inc.computed_offset_width(modal), 300.0);
    }

    // P1 #6A/B: Hidden `.box:empty` revealed by `appendChild` AND by `Text("") -> "hi"`.
    for via_text in [false, true] {
        let rules = vec![
            make_rule(".box", &[("width", "120px"), ("height", "40px")]),
            make_rule(".box:empty", &[("display", "none")]),
        ];
        let index = CompiledLayoutRuleIndex::from_cached_rules(&rules);
        let (mut dom, html, body) = make_doc_body();
        let bx = mk_el(&mut dom, "div", "box");
        dom.append_child(body, bx);
        let txt = if via_text {
            let t = dom.create_text(String::new());
            dom.append_child(bx, t);
            Some(t)
        } else {
            None
        };
        let mut inc = LayoutEngine::new(vp);
        inc.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &index, 1);
        assert!(!inc.has_layout_node(bx));
        if let Some(t) = txt {
            if let Some(n) = dom.get_mut(t)
                && let NodeData::Text(s) = &mut n.data
            {
                *s = "hi".into();
            }
            inc.mark_node_style_dirty(t);
            check_parity(61, &dom, &index, &[html, body, bx, t], &mut inc);
        } else {
            let sp = mk_el(&mut dom, "span", "");
            dom.append_child(bx, sp);
            inc.mark_children_dirty(bx);
            check_parity(60, &dom, &index, &[html, body, bx, sp], &mut inc);
        }
        assert_eq!(inc.computed_offset_width(bx), 120.0);
    }
}
