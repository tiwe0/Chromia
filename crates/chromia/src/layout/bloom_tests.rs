use super::*;
use crate::css_selectors::parse_selector_list;
use crate::dom::node::{Attribute, QualName};

fn el(tag: &str, attrs: &[(&str, &str)]) -> ElementData {
    ElementData {
        name: QualName::new(tag),
        attrs: attrs
            .iter()
            .map(|(k, v)| Attribute {
                name: QualName::new(*k),
                value: (*v).to_string(),
            })
            .collect(),
        popover_open: false,
        hovered: false,
        shadow_root: None,
    }
}

fn cls_el(cls: &str) -> ElementData {
    el("div", &[("class", cls)])
}

fn unrelated_tailwind_chain(table: &AncestorFilterTable, extra: &[(&str, &str)]) -> AncestorMask {
    (0..20).fold(AncestorMask::EMPTY, |mask, depth| {
        let classes = (0..12)
            .map(|i| format!("r-tw-depth{depth}-cls{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let mut attrs = vec![("class", classes.as_str())];
        attrs.extend_from_slice(extra);
        mask.union(table.element_mask(&el("div", &attrs)))
    })
}

#[test]
fn exact_ancestor_mask_zero_fp_under_200_unrelated_classes_at_depth_20() {
    let xcom = parse_selector_list(".x-commerce :not(:where(.not-x-commerce, .not-x-commerce *))")
        .unwrap();
    let rtl = parse_selector_list(r#"[dir="rtl"] *"#).unwrap();

    let keys_xcom = extract_required_ancestor_keys(&xcom[0]);
    let keys_rtl = extract_required_ancestor_keys(&rtl[0]);

    let mut table = AncestorFilterTable::default();
    for k in keys_xcom.iter().chain(keys_rtl.iter()) {
        table.register_key(k);
    }
    assert_eq!(table.len(), 2);
    assert!(!table.has_overflow);

    let req_xcom = table.mask_for_keys(&keys_xcom);
    let req_rtl = table.mask_for_keys(&keys_rtl);
    assert!(!req_xcom.is_empty());
    assert!(!req_rtl.is_empty());
    assert_eq!(req_xcom.overflow, [0; 4]);
    assert_eq!(req_rtl.overflow, [0; 4]);

    // Simulate 20 nested Tailwind/RNW divs carrying 240 unrelated classes + dir="ltr".
    let chain_mask = unrelated_tailwind_chain(&table, &[("dir", "ltr")]);

    assert!(
        chain_mask.is_empty(),
        "unrelated Tailwind classes & dir=ltr must set ZERO bits"
    );
    assert!(!chain_mask.contains_all(req_xcom));
    assert!(!chain_mask.contains_all(req_rtl));

    // Adding an ancestor with `.x-commerce` or `DIR="RTL"` matches cleanly (0% FN).
    let xcom_anc = el("div", &[("class", "foo x-commerce bar")]);
    assert!(
        chain_mask
            .union(table.element_mask(&xcom_anc))
            .contains_all(req_xcom)
    );
    let rtl_anc = el("section", &[("DIR", "RTL")]);
    assert!(
        chain_mask
            .union(table.element_mask(&rtl_anc))
            .contains_all(req_rtl)
    );
}

#[test]
fn sibling_isolation_branch_intersection_and_256_exact_cap() {
    let sib_only = parse_selector_list(".prev + .target").unwrap();
    assert!(extract_required_ancestor_keys(&sib_only[0]).is_empty());

    let parent_then_sib = parse_selector_list(".wrap > .prev + .target").unwrap();
    assert_eq!(
        extract_required_ancestor_keys(&parent_then_sib[0]),
        vec![AncestorKey::Class("wrap".into())]
    );

    let is_common = parse_selector_list(":is(.a > .x, .a > .y)").unwrap();
    assert_eq!(
        extract_required_ancestor_keys(&is_common[0]),
        vec![AncestorKey::Class("a".into())]
    );

    let is_disjoint = parse_selector_list(":is(.a > .x, .b > .y)").unwrap();
    assert!(extract_required_ancestor_keys(&is_disjoint[0]).is_empty());

    let not_anc = parse_selector_list(":not(.bad) > .child").unwrap();
    assert!(extract_required_ancestor_keys(&not_anc[0]).is_empty());

    // Exactly 256 distinct keys: zero overflow activation, 0% FP across all 256 pairs.
    let mut table = AncestorFilterTable::default();
    for i in 0..AncestorMask::MAX_BITS {
        table.register_key(&AncestorKey::Class(format!("exact-{i}")));
    }
    assert_eq!(table.len(), AncestorMask::MAX_BITS);
    assert!(!table.has_overflow);
    let m0 = table.element_mask(&el("div", &[("class", "exact-0")]));
    assert_eq!(m0.overflow, [0; 4]);
    for i in 0..AncestorMask::MAX_BITS {
        let req = table.mask_for_keys(&[AncestorKey::Class(format!("exact-{i}"))]);
        assert_eq!(req.overflow, [0; 4]);
        assert_eq!(m0.contains_all(req), i == 0);
    }
}

#[test]
fn secondary_overflow_bloom_beyond_256_zero_fn_and_near_zero_fp() {
    let mut table = AncestorFilterTable::default();
    let exact_n = AncestorMask::MAX_BITS;
    let pending: Vec<_> = (0..exact_n)
        .map(|i| {
            (
                i as u32,
                0u8,
                vec![AncestorKey::Class(format!("exact-{i}"))],
            )
        })
        .chain((0..160).map(|i| {
            (
                (exact_n + i) as u32,
                2u8,
                vec![AncestorKey::Class(format!("ovf-cls-{i}"))],
            )
        }))
        .collect();
    let mut assigned = vec![AncestorMask::EMPTY; pending.len()];
    table.finalize_entries(pending, |idx, m| assigned[idx as usize] = m);

    let ovf_id = AncestorKey::Id("ovf-root".into());
    let ovf_attr = AncestorKey::Attr("data-ovf-flag".into());
    let ovf_exact = AncestorKey::AttrExact("data-ovf-role".into(), "admin".into());
    let ovf_tag = AncestorKey::Tag("x-ovf-host".into());
    for k in [&ovf_id, &ovf_attr, &ovf_exact, &ovf_tag, &ovf_exact] {
        table.register_key(k);
    }
    assert_eq!(table.len(), exact_n);
    assert!(table.has_overflow);
    assert_eq!(table.overflow.by_attr_exact["data-ovf-role"].len(), 1);
    for m in &assigned[..exact_n] {
        assert_eq!(m.overflow, [0; 4]);
        assert!(!m.is_empty());
    }

    // 1. Deep DOM with 240 unrelated Tailwind classes sets ZERO bits in exact & overflow.
    let unrelated_chain = unrelated_tailwind_chain(&table, &[]);
    assert!(unrelated_chain.is_empty());
    for m in &assigned[exact_n..] {
        assert_eq!(m.exact, [0; 4]);
        assert_ne!(m.overflow, [0; 4]);
        assert!(!unrelated_chain.contains_all(*m));
        assert!(AncestorMask::ALL.contains_all(*m));
    }

    // 2. 0% FN across every overflowed key variant (incl. case-insensitive AttrExact/Tag).
    let hits = |e: ElementData, k: &AncestorKey| {
        table
            .element_mask(&e)
            .contains_all(table.mask_for_keys(std::slice::from_ref(k)))
    };
    for i in 0..160 {
        let em = table.element_mask(&cls_el(&format!("ovf-cls-{i}")));
        assert!(em.contains_all(assigned[exact_n + i]), "FN on ovf-cls-{i}");
    }
    assert!(hits(el("div", &[("ID", "ovf-root")]), &ovf_id));
    assert!(hits(el("div", &[("DATA-OVF-FLAG", "")]), &ovf_attr));
    assert!(hits(el("div", &[("DATA-OVF-ROLE", "ADMIN")]), &ovf_exact));
    assert!(!hits(el("div", &[("DATA-OVF-ROLE", "guest")]), &ovf_exact));
    assert!(hits(el("X-OVF-HOST", &[]), &ovf_tag));

    // 3. Mixed exact + overflow rule requires BOTH, and 0% FP on exact keys.
    let mixed_req = table.mask_for_keys(&[
        AncestorKey::Class("exact-7".into()),
        AncestorKey::Class("ovf-cls-42".into()),
    ]);
    let only_exact = table.element_mask(&cls_el("exact-7"));
    let only_ovf = table.element_mask(&cls_el("ovf-cls-42"));
    assert!(!only_exact.contains_all(mixed_req));
    assert!(!only_ovf.contains_all(mixed_req));
    assert!(only_exact.union(only_ovf).contains_all(mixed_req));

    // 4. Near-0% FP when 8 overflowed referenced keys are active on an ancestor chain.
    let active_chain = (0..8).fold(AncestorMask::EMPTY, |acc, i| {
        acc.union(table.element_mask(&cls_el(&format!("ovf-cls-{i}"))))
    });
    assert_eq!(active_chain.exact, [0; 4]);
    let fp_count = (8..160)
        .filter(|i| active_chain.contains_all(assigned[exact_n + i]))
        .count();
    assert!(fp_count <= 5, "expected near-0% FP, got {fp_count}");
}
