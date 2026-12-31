use super::*;
use crate::css_selectors::parse_selector_list;
use crate::css_values::property::{CssValue, PropertyId};
use crate::css_values::types::display::Display;
use crate::dom::node::{Attribute, QualName};

fn rule(sel: &str, prop: &str, val: &str) -> CachedRule {
    CachedRule {
        selector_str: sel.to_string(),
        selectors: parse_selector_list(sel).unwrap(),
        declarations: HashMap::from([(prop.to_string(), val.to_string())]),
    }
}

#[test]
fn where_is_and_attr_selectors_avoid_universal_bucket_and_track_attrs() {
    let rules = vec![
        rule(":where(h1, h2, h3)", "display", "block"),
        rule(":is(.a, .b)", "width", "120px"),
        rule(
            ":where([hidden]:not([hidden=\"until-found\"]))",
            "display",
            "none",
        ),
        rule("[data-theme=\"dark\"] .card", "padding", "8px"),
        rule("div:has([data-open])", "height", "200px"),
        rule("a:link", "width", "120px"),
        rule("a:any-link", "height", "40px"),
        rule("div:popover-open", "display", "block"),
        rule("details:open", "display", "block"),
        rule(":root", "font-size", "16px"),
        rule("*", "box-sizing", "border-box"),
    ];
    let idx = CompiledLayoutRuleIndex::from_cached_rules(&rules);
    assert_eq!(
        idx.universal_len(),
        1,
        "only `*` should fall into universal bucket"
    );
    assert!(idx.references_attr("hidden"));
    assert!(idx.references_attr("data-theme"));
    assert!(idx.references_attr("data-open"));
    assert!(idx.references_attr("href"));
    assert!(idx.references_attr("popover"));
    assert!(idx.references_attr("open"));
    assert!(!idx.references_attr("data-unrelated"));

    let mut dom = Dom::new();
    let hidden_div = dom.create_element(
        QualName::new("div"),
        vec![Attribute {
            name: QualName::new("hidden"),
            value: String::new(),
        }],
    );
    dom.append_child(NodeId::DOCUMENT, hidden_div);
    let res = idx.resolve_element(
        &dom,
        hidden_div,
        dom.get(hidden_div).unwrap().as_element().unwrap(),
        &ResolveContext::default(),
    );
    assert_eq!(
        res.cascaded.get(&PropertyId::Display),
        Some(&CssValue::Display(Display::None))
    );
}

#[test]
fn tailwind_v4_child_variants_and_parent_has_use_parent_buckets() {
    let rules = vec![
        rule(r":is(.\*\:flex-1 > *)", "flex-grow", "1"),
        rule(r":is(.\*\:block > *)", "display", "block"),
        rule(
            r":where(.space-y-2 > :not(:last-child))",
            "margin-bottom",
            "8px",
        ),
        rule(
            r#"[data-truncated-list="feed"] > :has([data-popup-open])"#,
            "display",
            "flex",
        ),
        rule(
            r":is(:where(.group\/role):last-child .group-last\/role\:hidden)",
            "display",
            "none",
        ),
        rule(r#"[dir="rtl"] *"#, "margin-left", "12px"),
    ];
    let idx = CompiledLayoutRuleIndex::from_cached_rules(&rules);
    assert_eq!(
        idx.universal_len(),
        1,
        "only `[dir=\"rtl\"] *` should remain in universal; child variants & parent-anchored :has() must land in parent buckets"
    );
    assert!(idx.has_parent_buckets);

    // Build DOM verifying every parent-bucketed & bloom-filtered rule still resolves accurately.
    let mut dom = Dom::new();
    let wrap = dom.create_element(
        QualName::new("div"),
        vec![
            Attribute {
                name: QualName::new("class"),
                value: "*:flex-1 space-y-2".into(),
            },
            Attribute {
                name: QualName::new("data-truncated-list"),
                value: "feed".into(),
            },
            Attribute {
                name: QualName::new("dir"),
                value: "ltr".into(),
            },
        ],
    );
    dom.append_child(NodeId::DOCUMENT, wrap);

    let child1 = dom.create_element(QualName::new("div"), vec![]);
    let child2 = dom.create_element(QualName::new("div"), vec![]);
    let popup = dom.create_element(
        QualName::new("span"),
        vec![Attribute {
            name: QualName::new("data-popup-open"),
            value: "true".into(),
        }],
    );
    dom.append_child(wrap, child1);
    dom.append_child(wrap, child2);
    dom.append_child(child1, popup);

    let wrap_elem = dom.get(wrap).unwrap().as_element().unwrap();
    let child1_elem = dom.get(child1).unwrap().as_element().unwrap();
    let child2_elem = dom.get(child2).unwrap().as_element().unwrap();

    let mask_under_wrap = idx.element_ancestor_mask(wrap_elem);
    let ctx = ResolveContext::default();

    let res1 = idx.resolve_element_with_mask(&dom, child1, child1_elem, &ctx, mask_under_wrap);
    assert_eq!(
        res1.cascaded.get(&PropertyId::Display),
        Some(&CssValue::Display(Display::Flex)),
        "parent-bucketed `[data-truncated-list] > :has([data-popup-open])` must match child1"
    );
    assert!(
        res1.cascaded.contains_key(&PropertyId::FlexGrow),
        "parent-bucketed `:is(.*:flex-1 > *)` must match child1"
    );
    assert!(
        res1.cascaded.contains_key(&PropertyId::MarginBottom),
        "parent-bucketed `:where(.space-y-2 > :not(:last-child))` must match child1"
    );
    assert!(
        !res1.cascaded.contains_key(&PropertyId::MarginLeft),
        "`[dir=\"rtl\"] *` must NOT match under dir=ltr"
    );

    let res2 = idx.resolve_element_with_mask(&dom, child2, child2_elem, &ctx, mask_under_wrap);
    assert!(
        !res2.cascaded.contains_key(&PropertyId::MarginBottom),
        "`:not(:last-child)` must not match last child"
    );
    assert!(
        res2.cascaded.contains_key(&PropertyId::FlexGrow),
        "`:is(.*:flex-1 > *)` must match child2"
    );

    // Under a `dir="rtl"` ancestor, `[dir="rtl"] *` must NOT suffer any false negative.
    let rtl_wrap = dom.create_element(
        QualName::new("div"),
        vec![Attribute {
            name: QualName::new("dir"),
            value: "rtl".into(),
        }],
    );
    let rtl_child = dom.create_element(QualName::new("div"), vec![]);
    dom.append_child(NodeId::DOCUMENT, rtl_wrap);
    dom.append_child(rtl_wrap, rtl_child);
    let rtl_mask = idx.element_ancestor_mask(dom.get(rtl_wrap).unwrap().as_element().unwrap());
    let res_rtl = idx.resolve_element_with_mask(
        &dom,
        rtl_child,
        dom.get(rtl_child).unwrap().as_element().unwrap(),
        &ctx,
        rtl_mask,
    );
    assert!(
        res_rtl.cascaded.contains_key(&PropertyId::MarginLeft),
        "`[dir=\"rtl\"] *` must match under dir=rtl with exact ancestor mask enabled"
    );
}

#[test]
fn x_commerce_and_rtl_univ_rules_have_zero_fp_under_deep_tailwind_dom() {
    let rules = vec![
        rule(
            ".x-commerce :not(:where(.not-x-commerce, .not-x-commerce *))",
            "display",
            "flex",
        ),
        rule(r#"[dir="rtl"] *"#, "margin-left", "10px"),
    ];
    let idx = CompiledLayoutRuleIndex::from_cached_rules(&rules);

    let mut dom = Dom::new();
    let mut parent = NodeId::DOCUMENT;
    let mut anc_mask = AncestorMask::EMPTY;
    for depth in 0..20 {
        let classes = (0..12)
            .map(|i| format!("r-tw-d{depth}-c{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let el = dom.create_element(
            QualName::new("div"),
            vec![
                Attribute {
                    name: QualName::new("class"),
                    value: classes,
                },
                Attribute {
                    name: QualName::new("dir"),
                    value: "ltr".into(),
                },
            ],
        );
        dom.append_child(parent, el);
        anc_mask =
            anc_mask.union(idx.element_ancestor_mask(dom.get(el).unwrap().as_element().unwrap()));
        parent = el;
    }

    let leaf = dom.create_element(QualName::new("span"), vec![]);
    dom.append_child(parent, leaf);
    assert!(
        anc_mask.is_empty(),
        "240 unrelated Tailwind classes and dir=ltr across depth 20 must set ZERO ancestor bits"
    );
    assert_eq!(idx.universal.len(), 2);
    for &entry_idx in &idx.universal {
        let req = idx.entries[entry_idx as usize].required_ancestor_mask;
        assert!(!req.is_empty());
        assert!(
            !anc_mask.contains_all(req),
            "exact AncestorMask must reject 100% of .x-commerce and [dir=rtl] rules with 0 FP"
        );
    }
    let res = idx.resolve_element_with_mask(
        &dom,
        leaf,
        dom.get(leaf).unwrap().as_element().unwrap(),
        &ResolveContext::default(),
        anc_mask,
    );
    assert!(!res.cascaded.contains_key(&PropertyId::Display));
    assert!(!res.cascaded.contains_key(&PropertyId::MarginLeft));

    // When `.x-commerce` IS an ancestor, the rule resolves accurately (0% FN).
    let xcom = dom.create_element(
        QualName::new("div"),
        vec![Attribute {
            name: QualName::new("class"),
            value: "x-commerce".into(),
        }],
    );
    let xcom_leaf = dom.create_element(QualName::new("span"), vec![]);
    dom.append_child(NodeId::DOCUMENT, xcom);
    dom.append_child(xcom, xcom_leaf);
    let xcom_mask = idx.element_ancestor_mask(dom.get(xcom).unwrap().as_element().unwrap());
    let res_xcom = idx.resolve_element_with_mask(
        &dom,
        xcom_leaf,
        dom.get(xcom_leaf).unwrap().as_element().unwrap(),
        &ResolveContext::default(),
        xcom_mask,
    );
    assert_eq!(
        res_xcom.cascaded.get(&PropertyId::Display),
        Some(&CssValue::Display(Display::Flex))
    );
}

#[test]
fn single_probe_resolve_element_for_tree_matches_standalone_to_taffy_exactly() {
    // Include subject rules, Tailwind v4 parent-child rules, parent-attr :has(),
    // exact ancestor rules, and >256 overflow ancestor rules to verify 100% parity
    // between single-probe `resolve_element_for_tree` and standalone `resolve_element_to_taffy`.
    let mut rules: Vec<CachedRule> = (0..270)
        .map(|i| rule(&format!(".anc-ovf-{i} .deep-target"), "padding-left", "9px"))
        .collect();
    rules.extend([
        rule(r":is(.\*\:flex-1 > *)", "flex-grow", "1"),
        rule(
            r":where(.space-y-2 > :not(:last-child))",
            "margin-bottom",
            "8px",
        ),
        rule(r#"[data-list="1"] > :has([data-open])"#, "width", "210px"),
        rule(r#"[dir="rtl"] *"#, "margin-left", "14px"),
        rule("#abs-child", "position", "absolute"),
        rule("#abs-child", "top", "12px"),
        rule("#hidden-child", "display", "none"),
        rule(".deep-target", "height", "44px"),
        rule(".anc-ovf-265 .deep-target", "padding-right", "17px"),
    ]);
    let idx = CompiledLayoutRuleIndex::from_cached_rules(&rules);

    let mut dom = Dom::new();
    let outer = dom.create_element(
        QualName::new("section"),
        vec![
            Attribute {
                name: QualName::new("class"),
                value: "anc-ovf-265 anc-ovf-3".into(),
            },
            Attribute {
                name: QualName::new("dir"),
                value: "rtl".into(),
            },
        ],
    );
    dom.append_child(NodeId::DOCUMENT, outer);

    let parent = dom.create_element(
        QualName::new("div"),
        vec![
            Attribute {
                name: QualName::new("class"),
                value: "*:flex-1 space-y-2".into(),
            },
            Attribute {
                name: QualName::new("data-list"),
                value: "1".into(),
            },
        ],
    );
    dom.append_child(outer, parent);

    let abs_child = dom.create_element(
        QualName::new("div"),
        vec![
            Attribute {
                name: QualName::new("id"),
                value: "abs-child".into(),
            },
            Attribute {
                name: QualName::new("class"),
                value: "deep-target".into(),
            },
        ],
    );
    let open_leaf = dom.create_element(
        QualName::new("span"),
        vec![Attribute {
            name: QualName::new("data-open"),
            value: "1".into(),
        }],
    );
    let hidden_child = dom.create_element(
        QualName::new("div"),
        vec![Attribute {
            name: QualName::new("id"),
            value: "hidden-child".into(),
        }],
    );
    dom.append_child(parent, abs_child);
    dom.append_child(abs_child, open_leaf);
    dom.append_child(parent, hidden_child);

    let ctx = ResolveContext::default();
    let mut cand_buf: Vec<u32> = Vec::new();

    // Walk outer -> parent -> {abs_child, hidden_child} using single-probe tree API
    // and assert 100% field-for-field equivalence with standalone `resolve_element_to_taffy`.
    let outer_el = dom.get(outer).unwrap().as_element().unwrap();
    let outer_start = cand_buf.len();
    let (tree_outer, outer_mask) = idx.resolve_element_for_tree(
        TreeResolveInput {
            dom: &dom,
            node_id: outer,
            elem: outer_el,
            ctx: &ctx,
            ancestor_mask: AncestorMask::EMPTY,
            has_children: true,
            parent_cand_range: (0, 0),
        },
        &mut cand_buf,
    );
    let ref_outer = idx.resolve_element_to_taffy(&dom, outer, outer_el, &ctx, AncestorMask::EMPTY);
    assert_eq!(tree_outer.taffy, ref_outer.taffy);
    assert_eq!(outer_mask, idx.element_ancestor_mask(outer_el));
    let outer_range = (outer_start, cand_buf.len() - outer_start);

    let parent_el = dom.get(parent).unwrap().as_element().unwrap();
    let parent_start = cand_buf.len();
    let (tree_parent, parent_mask) = idx.resolve_element_for_tree(
        TreeResolveInput {
            dom: &dom,
            node_id: parent,
            elem: parent_el,
            ctx: &ctx,
            ancestor_mask: outer_mask,
            has_children: true,
            parent_cand_range: outer_range,
        },
        &mut cand_buf,
    );
    let ref_parent = idx.resolve_element_to_taffy(&dom, parent, parent_el, &ctx, outer_mask);
    assert_eq!(tree_parent.taffy, ref_parent.taffy);
    assert_eq!(parent_mask, idx.element_ancestor_mask(parent_el));
    let parent_range = (parent_start, cand_buf.len() - parent_start);
    let child_anc_mask = outer_mask.union(parent_mask);

    for (nid, has_kids) in [(abs_child, true), (hidden_child, false)] {
        let el = dom.get(nid).unwrap().as_element().unwrap();
        let (tree_res, _) = idx.resolve_element_for_tree(
            TreeResolveInput {
                dom: &dom,
                node_id: nid,
                elem: el,
                ctx: &ctx,
                ancestor_mask: child_anc_mask,
                has_children: has_kids,
                parent_cand_range: parent_range,
            },
            &mut cand_buf,
        );
        let ref_res = idx.resolve_element_to_taffy(&dom, nid, el, &ctx, child_anc_mask);
        assert_eq!(tree_res.taffy, ref_res.taffy);
        assert_eq!(tree_res.position, ref_res.position);
        assert_eq!(tree_res.is_display_none, ref_res.is_display_none);
        assert_eq!(tree_res.scroll_clip_mask, ref_res.scroll_clip_mask);
    }

    // Verify overflow ancestor rule `.anc-ovf-265 .deep-target` + parent rules actually applied!
    let abs_el = dom.get(abs_child).unwrap().as_element().unwrap();
    let (abs_res, _) = idx.resolve_element_for_tree(
        TreeResolveInput {
            dom: &dom,
            node_id: abs_child,
            elem: abs_el,
            ctx: &ctx,
            ancestor_mask: child_anc_mask,
            has_children: false,
            parent_cand_range: parent_range,
        },
        &mut cand_buf,
    );
    assert_eq!(abs_res.taffy.flex_grow, 1.0);
    assert_eq!(abs_res.taffy.size.width, taffy::Dimension::length(210.0));
    assert_eq!(
        abs_res.taffy.padding.right,
        taffy::LengthPercentage::length(17.0)
    );
    assert_eq!(
        abs_res.taffy.margin.left,
        taffy::LengthPercentageAuto::length(14.0)
    );
    assert_eq!(
        abs_res.taffy.margin.bottom,
        taffy::LengthPercentageAuto::length(8.0)
    );
}
