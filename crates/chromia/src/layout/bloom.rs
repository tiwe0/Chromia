//! Exact indexed 256-bit ancestor bitmask + 256-bit secondary overflow Bloom
//! filter (`AncestorMask`) and per-stylesheet `AncestorFilterTable`.
//!
//! Unlike a fixed 64-bit hash Bloom filter (which saturates to `u64::MAX` at
//! depth 3–4 on Tailwind / React Native Web DOMs carrying 10–15 classes per
//! node), `AncestorFilterTable` indexes **only** the distinct ancestor keys
//! actually referenced by layout rules in the active stylesheet:
//! - The top 256 prioritized referenced ancestor keys receive dedicated exact
//!   bit slots `0..256` (`exact: [u64; 4]`) — **0% false positives, 0% false
//!   negatives** — prioritizing high-fanout universal and tag/attr rules, and
//!   selective `Id`/`Class`/`AttrExact`/`Attr` keys over `Tag`.
//! - When a giant stylesheet references **more than 256** distinct ancestor
//!   keys, keys beyond slot 255 are registered into a dedicated 256-bit
//!   secondary Bloom filter (`overflow: [u64; 4]`) using two deterministic
//!   independent FNV-1a bit indices `(b1, b2)`. Unreferenced Tailwind classes
//!   on DOM elements still touch **zero bits** in both `exact` and `overflow`,
//!   preserving 0% FN always, 0% FP on the top 256 keys, and near-0% FP on
//!   keys 257+. When `<= 256` keys exist, `has_overflow == false` and the hot
//!   path skips overflow lookups in a single branch.

use std::collections::{HashMap, HashSet};

use crate::css_selectors::ast::{
    AttributeOperator, Combinator, Component, PseudoClass, Selector, SimpleSelector,
};
use crate::dom::node::ElementData;

const MAX_EXACT_ATTR_VAL_LEN: usize = 64;

/// 256-bit exact ancestor presence mask (`exact`) paired with a 256-bit
/// secondary overflow Bloom filter (`overflow`) for stylesheets referencing
/// more than 256 distinct ancestor keys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AncestorMask {
    exact: [u64; 4],
    overflow: [u64; 4],
}

impl AncestorMask {
    /// Empty mask (root document, no element ancestors).
    pub const EMPTY: Self = Self {
        exact: [0; 4],
        overflow: [0; 4],
    };

    /// Saturated mask (matches every required mask). Used by standalone
    /// single-element callers that do not track an ancestor chain.
    pub const ALL: Self = Self {
        exact: [u64::MAX; 4],
        overflow: [u64::MAX; 4],
    };

    /// Maximum number of exact indexed ancestor keys supported in `exact`.
    pub const MAX_BITS: usize = 256;

    /// Set exact bit index `bit` (`0..=255`).
    #[inline]
    pub fn set_bit(&mut self, bit: u8) {
        self.exact[(bit >> 6) as usize] |= 1u64 << (bit & 63);
    }

    /// Set a pair of secondary overflow Bloom bit indices `(b1, b2)` (`0..=255`).
    #[inline]
    fn set_overflow_bits(&mut self, bits: (u8, u8)) {
        self.overflow[(bits.0 >> 6) as usize] |= 1u64 << (bits.0 & 63);
        self.overflow[(bits.1 >> 6) as usize] |= 1u64 << (bits.1 & 63);
    }

    /// Return `true` iff every bit set in `required` (both exact and overflow)
    /// is also set in `self`.
    #[inline]
    pub const fn contains_all(self, required: Self) -> bool {
        (self.exact[0] & required.exact[0]) == required.exact[0]
            && (self.exact[1] & required.exact[1]) == required.exact[1]
            && (self.exact[2] & required.exact[2]) == required.exact[2]
            && (self.exact[3] & required.exact[3]) == required.exact[3]
            && (self.overflow[0] & required.overflow[0]) == required.overflow[0]
            && (self.overflow[1] & required.overflow[1]) == required.overflow[1]
            && (self.overflow[2] & required.overflow[2]) == required.overflow[2]
            && (self.overflow[3] & required.overflow[3]) == required.overflow[3]
    }

    /// Bitwise union of two masks (used when propagating down to children).
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self {
            exact: [
                self.exact[0] | other.exact[0],
                self.exact[1] | other.exact[1],
                self.exact[2] | other.exact[2],
                self.exact[3] | other.exact[3],
            ],
            overflow: [
                self.overflow[0] | other.overflow[0],
                self.overflow[1] | other.overflow[1],
                self.overflow[2] | other.overflow[2],
                self.overflow[3] | other.overflow[3],
            ],
        }
    }

    /// Return `true` iff no bits are set in either `exact` or `overflow`.
    #[inline]
    pub const fn is_empty(self) -> bool {
        (self.exact[0]
            | self.exact[1]
            | self.exact[2]
            | self.exact[3]
            | self.overflow[0]
            | self.overflow[1]
            | self.overflow[2]
            | self.overflow[3])
            == 0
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

#[inline]
fn fnv1a_step(mut h: u64, bytes: &[u8]) -> u64 {
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[inline]
fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Compute two deterministic, distinct, domain-separated FNV-1a bit indices in
/// `0..=255` for an overflowed [`AncestorKey`].
fn overflow_bloom_bits(key: &AncestorKey) -> (u8, u8) {
    const FNV_OFFSET_1: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_OFFSET_2: u64 = 0x8422_2325_cbf2_9ce4;
    let feed = |h: u64| -> u64 {
        match key {
            AncestorKey::Id(s) => fnv1a_step(fnv1a_step(h, &[0x01]), s.as_bytes()),
            AncestorKey::Class(s) => fnv1a_step(fnv1a_step(h, &[0x02]), s.as_bytes()),
            AncestorKey::Attr(s) => fnv1a_step(fnv1a_step(h, &[0x03]), s.as_bytes()),
            AncestorKey::AttrExact(name, val) => {
                let h = fnv1a_step(fnv1a_step(h, &[0x04]), name.as_bytes());
                fnv1a_step(fnv1a_step(h, &[0x00]), val.as_bytes())
            }
            AncestorKey::Tag(s) => fnv1a_step(fnv1a_step(h, &[0x05]), s.as_bytes()),
        }
    };
    let h1 = mix64(feed(FNV_OFFSET_1));
    let h2 = mix64(feed(FNV_OFFSET_2));
    let b1 = (h1 ^ (h1 >> 32)) as u8;
    let mut b2 = (h2 ^ (h2 >> 32)) as u8;
    if b2 == b1 {
        b2 = b1.wrapping_add(((h2 >> 8) as u8) | 1);
    }
    (b1, b2)
}

/// Shared 5-kind ancestor key lookup map parameterized by slot payload (`u8`
/// for exact 256-bit slots, `(u8, u8)` for secondary overflow Bloom bits).
#[derive(Debug, Default)]
struct KeySlotMap<V> {
    by_id: HashMap<String, V>,
    by_class: HashMap<String, V>,
    by_attr: HashMap<String, V>,
    /// Keyed by ASCII-lowercased attribute name -> `(val_lower, slot)` pairs
    /// for zero-allocation exact attribute matching during tree walk.
    by_attr_exact: HashMap<String, Vec<(String, V)>>,
    by_tag: HashMap<String, V>,
}

impl<V: Copy> KeySlotMap<V> {
    fn insert(&mut self, key: &AncestorKey, val: V) {
        match key {
            AncestorKey::Id(id) => {
                self.by_id.insert(id.clone(), val);
            }
            AncestorKey::Class(cls) => {
                self.by_class.insert(cls.clone(), val);
            }
            AncestorKey::Attr(name) => {
                self.by_attr.insert(name.clone(), val);
            }
            AncestorKey::AttrExact(name, attr_val) => {
                self.by_attr_exact
                    .entry(name.clone())
                    .or_default()
                    .push((attr_val.clone(), val));
            }
            AncestorKey::Tag(tag) => {
                self.by_tag.insert(tag.clone(), val);
            }
        }
    }

    fn lookup(&self, key: &AncestorKey) -> Option<V> {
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

    #[inline]
    fn apply_element(&self, elem: &ElementData, mut on_hit: impl FnMut(V)) {
        if !self.by_tag.is_empty()
            && let Some(val) = lookup_ci_val(&self.by_tag, elem.name.local.as_str())
        {
            on_hit(val);
        }
        let check_id = !self.by_id.is_empty();
        let check_cls = !self.by_class.is_empty();
        let check_attr = !self.by_attr.is_empty();
        let check_exact = !self.by_attr_exact.is_empty();
        if check_id || check_cls || check_attr || check_exact {
            for attr in &elem.attrs {
                let name = attr.name.local.as_str();
                if check_id && name.eq_ignore_ascii_case("id") {
                    if let Some(&val) = self.by_id.get(attr.value.as_str()) {
                        on_hit(val);
                    }
                } else if check_cls && name.eq_ignore_ascii_case("class") {
                    for cls in attr.value.split_whitespace() {
                        if let Some(&val) = self.by_class.get(cls) {
                            on_hit(val);
                        }
                    }
                }
                if check_attr && let Some(val) = lookup_ci_val(&self.by_attr, name) {
                    on_hit(val);
                }
                if check_exact && let Some(pairs) = lookup_ci_pairs(&self.by_attr_exact, name) {
                    for (val_lower, slot) in pairs {
                        if attr.value.eq_ignore_ascii_case(val_lower) {
                            on_hit(*slot);
                        }
                    }
                }
            }
        }
    }
}

/// Per-stylesheet table mapping only the ancestor keys actually referenced by
/// layout rules to exact bit slots `0..256`, with a secondary 256-bit Bloom
/// table for any additional referenced keys beyond slot 255.
#[derive(Debug, Default)]
pub struct AncestorFilterTable {
    exact: KeySlotMap<u8>,
    next_bit: usize,
    overflow: KeySlotMap<(u8, u8)>,
    has_overflow: bool,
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
        self.next_bit == 0 && !self.has_overflow
    }

    /// Register `key` into the exact 256-slot table if a slot remains, or into
    /// the secondary 256-bit overflow Bloom table once exact slots are full.
    pub(crate) fn register_key(&mut self, key: &AncestorKey) {
        if self.lookup_bit(key).is_some() {
            return;
        }
        if self.next_bit < AncestorMask::MAX_BITS {
            let bit = self.next_bit as u8;
            self.next_bit += 1;
            self.exact.insert(key, bit);
            return;
        }
        if self.has_overflow && self.overflow.lookup(key).is_some() {
            return;
        }
        let bits = overflow_bloom_bits(key);
        self.has_overflow = true;
        self.overflow.insert(key, bits);
    }

    /// Look up the exact bit assigned to `key`, or `None` if it overflowed the
    /// 256-slot exact table or is unregistered.
    pub(crate) fn lookup_bit(&self, key: &AncestorKey) -> Option<u8> {
        self.exact.lookup(key)
    }

    /// Build the required `AncestorMask` for a slice of unconditionally-required
    /// ancestor keys (setting exact bits for top-256 keys and secondary Bloom
    /// bits for overflowed referenced keys; unregistered keys remain unset for
    /// 0% FN).
    pub(crate) fn mask_for_keys(&self, keys: &[AncestorKey]) -> AncestorMask {
        let mut mask = AncestorMask::EMPTY;
        for key in keys {
            if let Some(bit) = self.lookup_bit(key) {
                mask.set_bit(bit);
            } else if self.has_overflow
                && let Some(bits) = self.overflow.lookup(key)
            {
                mask.set_overflow_bits(bits);
            }
        }
        mask
    }

    /// Assign exact 256-bit ancestor slots (and secondary overflow Bloom bits
    /// beyond slot 255) prioritizing high-fanout buckets (`tier`: 0 = Universal,
    /// 1 = Tag/Attr/Parent, 2 = Class/Id) and selective keys first (`Id` ->
    /// `Class` -> `AttrExact` -> `Attr` -> `Tag`), then invoke
    /// `set_mask(entry_idx, mask)` for each entry.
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

    /// Compute the ancestor mask contribution of a single DOM element.
    /// Touches only bits of ancestor keys actually referenced by the stylesheet;
    /// skips overflow tables in a single branch when `self.has_overflow == false`.
    pub fn element_mask(&self, elem: &ElementData) -> AncestorMask {
        if self.is_empty() {
            return AncestorMask::EMPTY;
        }
        let mut mask = AncestorMask::EMPTY;
        self.exact.apply_element(elem, |bit| mask.set_bit(bit));
        if self.has_overflow {
            self.overflow
                .apply_element(elem, |bits| mask.set_overflow_bits(bits));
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
fn lookup_ci_val<V: Copy>(map: &HashMap<String, V>, key: &str) -> Option<V> {
    if let Some(&v) = map.get(key) {
        return Some(v);
    }
    if key.bytes().any(|b| b.is_ascii_uppercase()) {
        return map.get(&key.to_ascii_lowercase()).copied();
    }
    None
}

#[inline]
fn lookup_ci_pairs<'a, V>(
    map: &'a HashMap<String, Vec<(String, V)>>,
    key: &str,
) -> Option<&'a [(String, V)]> {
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

    fn cls_el(cls: &str) -> ElementData {
        el("div", &[("class", cls)])
    }

    fn unrelated_tailwind_chain(
        table: &AncestorFilterTable,
        extra: &[(&str, &str)],
    ) -> AncestorMask {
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
}
