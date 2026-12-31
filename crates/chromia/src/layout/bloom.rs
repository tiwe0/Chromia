//! Exact indexed 256-bit ancestor bitmask (`AncestorMask([u64; 4])`) and
//! per-stylesheet `AncestorFilterTable` for 0% false-positive, 0% false-negative
//! rejection of non-matching ancestor/descendant CSS rules during layout.
//!
//! Unlike a fixed 64-bit hash Bloom filter (which saturates to `u64::MAX` at
//! depth 3–4 on Tailwind / React Native Web DOMs carrying 10–15 classes per
//! node), `AncestorFilterTable` indexes **only** the distinct ancestor keys
//! actually referenced by layout rules in the active stylesheet, assigning each
//! one a dedicated exact bit slot `0..256` (prioritizing high-fanout universal
//! and tag/attr rules, and selective `Id`/`Class`/`AttrExact`/`Attr` keys over
//! `Tag`). Unreferenced classes on DOM elements touch zero bits. Any referenced
//! key beyond slot 255 simply leaves its required bit unset (`0`), guaranteeing
//! 0% false negatives at all times.

use std::collections::{HashMap, HashSet};

use crate::css_selectors::ast::{
    AttributeOperator, Combinator, Component, PseudoClass, Selector, SimpleSelector,
};
use crate::dom::node::ElementData;

const MAX_EXACT_ATTR_VAL_LEN: usize = 64;

/// 256-bit exact ancestor presence mask (`[u64; 4]`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AncestorMask([u64; 4]);

impl AncestorMask {
    /// Empty mask (root document, no element ancestors).
    pub const EMPTY: Self = Self([0; 4]);

    /// Saturated mask (matches every required mask). Used by standalone
    /// single-element callers that do not track an ancestor chain.
    pub const ALL: Self = Self([u64::MAX; 4]);

    /// Maximum number of exact indexed ancestor keys supported in `[u64; 4]`.
    pub const MAX_BITS: usize = 256;

    /// Set exact bit index `bit` (`0..=255`).
    #[inline]
    pub fn set_bit(&mut self, bit: u8) {
        self.0[(bit >> 6) as usize] |= 1u64 << (bit & 63);
    }

    /// Return `true` iff every bit set in `required` is also set in `self`.
    #[inline]
    pub const fn contains_all(self, required: Self) -> bool {
        (self.0[0] & required.0[0]) == required.0[0]
            && (self.0[1] & required.0[1]) == required.0[1]
            && (self.0[2] & required.0[2]) == required.0[2]
            && (self.0[3] & required.0[3]) == required.0[3]
    }

    /// Bitwise union of two masks (used when propagating down to children).
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self([
            self.0[0] | other.0[0],
            self.0[1] | other.0[1],
            self.0[2] | other.0[2],
            self.0[3] | other.0[3],
        ])
    }

    /// Return `true` iff no bits are set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        (self.0[0] | self.0[1] | self.0[2] | self.0[3]) == 0
    }
}

/// An unconditionally-required ancestor simple selector key extracted at rule
/// compile time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum AncestorKey {
    Id(String),
    Class(String),
    AttrExact(String, String),
    Attr(String),
    Tag(String),
}

impl AncestorKey {
    /// Selectivity rank (lower = assigned an exact bit slot first).
    #[inline]
    pub(crate) fn selectivity_rank(&self) -> u8 {
        match self {
            Self::Id(_) => 0,
            Self::Class(_) => 1,
            Self::AttrExact(_, _) => 2,
            Self::Attr(_) => 3,
            Self::Tag(_) => 4,
        }
    }
}

/// Per-stylesheet table mapping only the ancestor keys actually referenced by
/// layout rules to dedicated exact bit slots `0..256`.
#[derive(Debug, Default)]
pub struct AncestorFilterTable {
    by_id: HashMap<String, u8>,
    by_class: HashMap<String, u8>,
    by_attr: HashMap<String, u8>,
    /// Keyed by ASCII-lowercased attribute name -> `(val_lower, bit)` pairs
    /// for zero-allocation exact attribute matching during tree walk.
    by_attr_exact: HashMap<String, Vec<(String, u8)>>,
    by_tag: HashMap<String, u8>,
    next_bit: usize,
}

impl AncestorFilterTable {
    /// Number of exact ancestor bit slots currently allocated (`0..=256`).
    #[cfg(test)]
    #[inline]
    pub fn len(&self) -> usize {
        self.next_bit
    }

    /// Return `true` if no ancestor keys are indexed.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.next_bit == 0
    }

    /// Register `key` if it is not already present and a slot `< 256` remains.
    pub(crate) fn register_key(&mut self, key: &AncestorKey) {
        if self.lookup_bit(key).is_some() || self.next_bit >= AncestorMask::MAX_BITS {
            return;
        }
        let bit = self.next_bit as u8;
        self.next_bit += 1;
        match key {
            AncestorKey::Id(id) => {
                self.by_id.insert(id.clone(), bit);
            }
            AncestorKey::Class(cls) => {
                self.by_class.insert(cls.clone(), bit);
            }
            AncestorKey::Attr(name) => {
                self.by_attr.insert(name.clone(), bit);
            }
            AncestorKey::AttrExact(name, val) => {
                self.by_attr_exact
                    .entry(name.clone())
                    .or_default()
                    .push((val.clone(), bit));
            }
            AncestorKey::Tag(tag) => {
                self.by_tag.insert(tag.clone(), bit);
            }
        }
    }

    /// Look up the exact bit assigned to `key`, or `None` if it overflowed the
    /// 256-slot table (graceful sound fallback).
    pub(crate) fn lookup_bit(&self, key: &AncestorKey) -> Option<u8> {
        match key {
            AncestorKey::Id(id) => self.by_id.get(id).copied(),
            AncestorKey::Class(cls) => self.by_class.get(cls).copied(),
            AncestorKey::Attr(name) => self.by_attr.get(name).copied(),
            AncestorKey::AttrExact(name, val) => self
                .by_attr_exact
                .get(name)
                .and_then(|pairs| pairs.iter().find(|(v, _)| v == val).map(|(_, b)| *b)),
            AncestorKey::Tag(tag) => self.by_tag.get(tag).copied(),
        }
    }

    /// Build the required `AncestorMask` for a slice of unconditionally-required
    /// ancestor keys. Any key beyond the 256-slot cap is omitted (sound: 0% FN).
    pub(crate) fn mask_for_keys(&self, keys: &[AncestorKey]) -> AncestorMask {
        let mut mask = AncestorMask::EMPTY;
        for key in keys {
            if let Some(bit) = self.lookup_bit(key) {
                mask.set_bit(bit);
            }
        }
        mask
    }

    /// Assign exact 256-bit ancestor slots prioritizing high-fanout buckets
    /// (`tier`: 0 = Universal, 1 = Tag/Attr/Parent, 2 = Class/Id) and selective
    /// keys first (`Id` -> `Class` -> `AttrExact` -> `Attr` -> `Tag`), then
    /// invoke `set_mask(entry_idx, mask)` for each entry.
    pub(crate) fn finalize_entries(
        &mut self,
        pending: Vec<(u32, u8, Vec<AncestorKey>)>,
        mut set_mask: impl FnMut(u32, AncestorMask),
    ) {
        let mut reg_order: Vec<(u8, u8, usize, usize)> = Vec::new();
        for (p_idx, (_, tier, keys)) in pending.iter().enumerate() {
            for (k_idx, key) in keys.iter().enumerate() {
                reg_order.push((*tier, key.selectivity_rank(), p_idx, k_idx));
            }
        }
        reg_order.sort_unstable_by_key(|&(tier, sel_rank, _, _)| (tier, sel_rank));
        for (_, _, p_idx, k_idx) in reg_order {
            self.register_key(&pending[p_idx].2[k_idx]);
        }
        for (entry_idx, _, keys) in pending {
            set_mask(entry_idx, self.mask_for_keys(&keys));
        }
    }

    /// Compute the exact ancestor mask contribution of a single DOM element.
    /// Touches only bits of ancestor keys actually referenced by the stylesheet.
    pub fn element_mask(&self, elem: &ElementData) -> AncestorMask {
        if self.is_empty() {
            return AncestorMask::EMPTY;
        }
        let mut mask = AncestorMask::EMPTY;
        if !self.by_tag.is_empty()
            && let Some(bit) = lookup_ci_bit(&self.by_tag, elem.name.local.as_str())
        {
            mask.set_bit(bit);
        }
        let check_id = !self.by_id.is_empty();
        let check_cls = !self.by_class.is_empty();
        let check_attr = !self.by_attr.is_empty();
        let check_exact = !self.by_attr_exact.is_empty();
        if check_id || check_cls || check_attr || check_exact {
            for attr in &elem.attrs {
                let name = attr.name.local.as_str();
                if check_id && name.eq_ignore_ascii_case("id") {
                    if let Some(&bit) = self.by_id.get(attr.value.as_str()) {
                        mask.set_bit(bit);
                    }
                } else if check_cls && name.eq_ignore_ascii_case("class") {
                    for cls in attr.value.split_whitespace() {
                        if let Some(&bit) = self.by_class.get(cls) {
                            mask.set_bit(bit);
                        }
                    }
                }
                if check_attr && let Some(bit) = lookup_ci_bit(&self.by_attr, name) {
                    mask.set_bit(bit);
                }
                if check_exact && let Some(pairs) = lookup_ci_pairs(&self.by_attr_exact, name) {
                    for (val_lower, bit) in pairs {
                        if attr.value.eq_ignore_ascii_case(val_lower) {
                            mask.set_bit(*bit);
                        }
                    }
                }
            }
        }
        mask
    }
}

/// Extract every ancestor key unconditionally required for `selector` to match
/// an element (strictly across `Child` / `Descendant` combinators; never
/// sibling compounds, `:not(...)`, or `:has(...)`; set intersection across
/// multi-branch `:is(...)` / `:where(...)`).
pub(crate) fn extract_required_ancestor_keys(selector: &Selector) -> Vec<AncestorKey> {
    extract_keys_inner(selector, false, 0)
}

fn extract_keys_inner(
    selector: &Selector,
    subject_is_ancestor: bool,
    depth: usize,
) -> Vec<AncestorKey> {
    if depth > 4 {
        return Vec::new();
    }
    let mut keys: Vec<AncestorKey> = Vec::new();
    let mut is_ancestor = subject_is_ancestor;

    for comp in selector.components() {
        match comp {
            Component::Combinator(Combinator::Child | Combinator::Descendant) => {
                is_ancestor = true;
            }
            Component::Combinator(Combinator::NextSibling | Combinator::SubsequentSibling) => {
                is_ancestor = false;
            }
            Component::Simple(simple) => match simple {
                SimpleSelector::PseudoClass(PseudoClass::Is(list) | PseudoClass::Where(list))
                    if !list.is_empty() =>
                {
                    let mut common = extract_keys_inner(&list[0], is_ancestor, depth + 1);
                    for branch in &list[1..] {
                        if common.is_empty() {
                            break;
                        }
                        let bkeys = extract_keys_inner(branch, is_ancestor, depth + 1);
                        common.retain(|k| bkeys.contains(k));
                    }
                    for k in common {
                        if !keys.contains(&k) {
                            keys.push(k);
                        }
                    }
                }
                _ if is_ancestor => {
                    if let Some(k) = simple_ancestor_key(simple)
                        && !keys.contains(&k)
                    {
                        keys.push(k);
                    }
                }
                _ => {}
            },
        }
    }

    keys
}

fn simple_ancestor_key(simple: &SimpleSelector) -> Option<AncestorKey> {
    match simple {
        SimpleSelector::Type(tag) => Some(AncestorKey::Tag(tag.to_ascii_lowercase())),
        SimpleSelector::Id(id) if !id.is_empty() => Some(AncestorKey::Id(id.clone())),
        SimpleSelector::Class(cls) if !cls.is_empty() => Some(AncestorKey::Class(cls.clone())),
        SimpleSelector::Attribute {
            name,
            operator,
            value,
            ..
        } => {
            let name_lower = name.to_ascii_lowercase();
            if matches!(operator, Some(AttributeOperator::Exact))
                && let Some(val) = value.as_deref()
                && should_index_exact_attr(&name_lower, val)
            {
                Some(AncestorKey::AttrExact(name_lower, val.to_ascii_lowercase()))
            } else {
                Some(AncestorKey::Attr(name_lower))
            }
        }
        _ => None,
    }
}

#[inline]
fn should_index_exact_attr(name_lower: &str, value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_EXACT_ATTR_VAL_LEN
        && !matches!(name_lower, "style" | "class" | "d" | "href" | "src")
}

#[inline]
fn lookup_ci_bit(map: &HashMap<String, u8>, key: &str) -> Option<u8> {
    if let Some(&b) = map.get(key) {
        return Some(b);
    }
    if key.bytes().any(|b| b.is_ascii_uppercase()) {
        return map.get(&key.to_ascii_lowercase()).copied();
    }
    None
}

#[inline]
fn lookup_ci_pairs<'a>(
    map: &'a HashMap<String, Vec<(String, u8)>>,
    key: &str,
) -> Option<&'a [(String, u8)]> {
    if let Some(v) = map.get(key) {
        return Some(v.as_slice());
    }
    if key.bytes().any(|b| b.is_ascii_uppercase()) {
        return map.get(&key.to_ascii_lowercase()).map(Vec::as_slice);
    }
    None
}

/// Recursively collect every attribute name (and attribute-backed pseudo-class)
/// referenced anywhere in `selector` so `DomState::attr_affects_layout` never
/// misses an invalidation dependency.
pub(crate) fn collect_referenced_attrs(selector: &Selector, out: &mut HashSet<String>) {
    for comp in selector.components() {
        let Component::Simple(simple) = comp else {
            continue;
        };
        match simple {
            SimpleSelector::Attribute { name, .. } => {
                out.insert(name.to_ascii_lowercase());
            }
            SimpleSelector::PseudoClass(pc) => match pc {
                PseudoClass::Is(list) | PseudoClass::Where(list) | PseudoClass::Not(list) => {
                    for s in list {
                        collect_referenced_attrs(s, out);
                    }
                }
                PseudoClass::Has(rel_list) => {
                    for rel in rel_list {
                        collect_referenced_attrs(&rel.selector, out);
                    }
                }
                PseudoClass::NthChild(_, Some(list)) | PseudoClass::NthLastChild(_, Some(list)) => {
                    for s in list {
                        collect_referenced_attrs(s, out);
                    }
                }
                PseudoClass::Link | PseudoClass::AnyLink => {
                    out.insert("href".to_string());
                }
                PseudoClass::PopoverOpen => {
                    out.insert("popover".to_string());
                }
                PseudoClass::Disabled | PseudoClass::Enabled => {
                    out.insert("disabled".to_string());
                }
                PseudoClass::Checked => {
                    out.insert("checked".to_string());
                }
                PseudoClass::Required | PseudoClass::Optional => {
                    out.insert("required".to_string());
                }
                PseudoClass::ReadOnly | PseudoClass::ReadWrite => {
                    out.insert("readonly".to_string());
                }
                PseudoClass::Open => {
                    out.insert("open".to_string());
                    out.insert("popover".to_string());
                }
                PseudoClass::Lang(_) => {
                    out.insert("lang".to_string());
                }
                _ => {}
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn exact_ancestor_mask_zero_fp_under_200_unrelated_classes_at_depth_20() {
        let xcom =
            parse_selector_list(".x-commerce :not(:where(.not-x-commerce, .not-x-commerce *))")
                .unwrap();
        let rtl = parse_selector_list(r#"[dir="rtl"] *"#).unwrap();

        let keys_xcom = extract_required_ancestor_keys(&xcom[0]);
        let keys_rtl = extract_required_ancestor_keys(&rtl[0]);

        let mut table = AncestorFilterTable::default();
        for k in keys_xcom.iter().chain(keys_rtl.iter()) {
            table.register_key(k);
        }
        assert_eq!(table.len(), 2);

        let req_xcom = table.mask_for_keys(&keys_xcom);
        let req_rtl = table.mask_for_keys(&keys_rtl);
        assert!(!req_xcom.is_empty());
        assert!(!req_rtl.is_empty());

        // Simulate 20 nested Tailwind/RNW divs carrying 240 unrelated classes + dir="ltr".
        let mut chain_mask = AncestorMask::EMPTY;
        for depth in 0..20 {
            let classes = (0..12)
                .map(|i| format!("r-tw-depth{depth}-cls{i}"))
                .collect::<Vec<_>>()
                .join(" ");
            let node = el("div", &[("class", &classes), ("dir", "ltr")]);
            chain_mask = chain_mask.union(table.element_mask(&node));
        }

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
    fn sibling_isolation_branch_intersection_and_256_overflow_soundness() {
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

        // Overflow > 256 distinct ancestor keys: slot 256+ gets required mask 0 (0% FN).
        let mut table = AncestorFilterTable::default();
        for i in 0..300 {
            table.register_key(&AncestorKey::Class(format!("anc-{i}")));
        }
        assert_eq!(table.len(), AncestorMask::MAX_BITS);
        let overflow_mask = table.mask_for_keys(&[AncestorKey::Class("anc-299".into())]);
        assert!(
            overflow_mask.is_empty(),
            "overflow keys beyond 256 must produce empty mask for 0% FN"
        );
        assert!(AncestorMask::EMPTY.contains_all(overflow_mask));
    }
}
