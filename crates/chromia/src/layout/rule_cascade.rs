//! The declarations of a [`CompiledLayoutRuleIndex`] that win for one element.
//!
//! One probe per attribute and tag name finds the candidate rules, a fixed
//! array on the stack keeps the best declaration of each property, and what
//! wins is handed to the layout or to a reader of the page.

use super::{
    BucketRange, CompiledDecl, CompiledLayoutRuleIndex, KeySlot, compile_layout_decl, sheet_cache,
};
use crate::css_parser::parse_declaration_list;
use crate::css_selectors::{Element, matches_selector};
use crate::css_values::property::{CssValue, PropertyId};
use crate::dom::Dom;
use crate::dom::element::DomElement;
use crate::dom::node::{ElementData, NodeData, NodeId};
use crate::layout::bloom::AncestorMask;
use crate::layout::direct_style::{
    ResolvedTaffyStyle, apply_compiled_action_direct, finalize_direct_borders,
};
use crate::layout::fast_hash::{FastMap, split_ascii_whitespace};
use crate::layout::resolve::ResolveContext;
use crate::layout::rules::{
    CascadeRank, CompiledDeclAction, ElementLayoutStyle, LayoutProp, apply_compiled_action,
    format_component_values,
};

/// CSS Cascading Level 5 priority tuple for compiled layout resolution:
/// `(important, is_inline, eff_layer, CascadeRank)` where `eff_layer` enforces
/// `@layer` precedence (reversed for `!important` author declarations) before
/// specificity and source order in [`CascadeRank`].
type IndexCascadeRank = (bool, bool, u32, CascadeRank);

#[inline]
fn layout_rank(
    important: bool,
    is_inline: bool,
    layer: u32,
    spec: (u32, u32, u32),
    order: u32,
) -> IndexCascadeRank {
    let eff = match (is_inline, important) {
        (true, _) => sheet_cache::UNLAYERED_RANK,
        (false, true) => u32::MAX - layer,
        (false, false) => layer,
    };
    let base: CascadeRank = (important, is_inline, spec.0, spec.1, spec.2, order);
    (important, is_inline, eff, base)
}

/// Per-node borrowed inputs for [`CompiledLayoutRuleIndex::resolve_element_for_tree`].
pub(crate) struct TreeResolveInput<'a> {
    pub dom: &'a Dom,
    pub node_id: NodeId,
    pub elem: &'a ElementData,
    pub ctx: &'a ResolveContext,
    pub ancestor_mask: AncestorMask,
    pub parent_cand_range: (usize, usize),
}

/// Optional tree-walk scratch state enabling single-probe subject + ancestor
/// mask + child parent-candidate collection in one pass over `elem.attrs`.
struct TreeProbeCtx<'a> {
    parent_cand_range: (usize, usize),
    parent_cand_buf: &'a mut Vec<u32>,
    elem_mask: &'a mut AncestorMask,
}

impl CompiledLayoutRuleIndex {
    #[inline]
    fn bucket_slice(&self, range: BucketRange) -> &[u32] {
        let start = range.start as usize;
        &self.bucket_entries[start..start + range.len as usize]
    }

    /// Resolve winning layout declarations for `node_id` using a zero-HashMap
    /// fixed stack cascade array and pre-parsed declaration actions.
    pub fn resolve_element(
        &self,
        dom: &Dom,
        node_id: NodeId,
        elem: &ElementData,
        ctx: &ResolveContext,
    ) -> ElementLayoutStyle {
        self.resolve_element_with_mask(dom, node_id, elem, ctx, AncestorMask::ALL)
    }

    /// Resolve winning layout declarations for `node_id` with a precomputed
    /// exact 256-bit ancestor mask for O(1) zero-FP rejection of ancestor rules.
    pub fn resolve_element_with_mask(
        &self,
        dom: &Dom,
        node_id: NodeId,
        elem: &ElementData,
        ctx: &ResolveContext,
        ancestor_mask: AncestorMask,
    ) -> ElementLayoutStyle {
        let mut out = ElementLayoutStyle::default();
        let mut border_visible: [Option<bool>; 4] = [None; 4];
        self.cascade_element(dom, node_id, elem, ancestor_mask, None, |action| {
            apply_compiled_action(action, ctx, &mut out, &mut border_visible);
        });

        // CSS Backgrounds & Borders Level 3 §3.3: initial `border-style` is
        // `none`, so computed border-width is `0px` unless a visible border
        // style is active; a visible style with no explicit width uses `3px`.
        for (visible, border) in border_visible.iter().zip(out.explicit_borders.iter_mut()) {
            match visible {
                Some(true) if border.is_none() => *border = Some(3.0),
                Some(true) => {}
                Some(false) | None => *border = Some(0.0),
            }
        }

        out
    }

    /// Resolve winning layout declarations for `node_id` directly into a
    /// stack-allocated [`ResolvedTaffyStyle`] with zero intermediate `HashMap`
    /// allocations (standalone callers without pre-collected parent candidates).
    #[cfg(test)]
    pub(crate) fn resolve_element_to_taffy(
        &self,
        dom: &Dom,
        node_id: NodeId,
        elem: &ElementData,
        ctx: &ResolveContext,
        ancestor_mask: AncestorMask,
    ) -> ResolvedTaffyStyle {
        let mut out = ResolvedTaffyStyle::default();
        let mut border_visible: [Option<bool>; 4] = [None; 4];
        let mut explicit_borders: [Option<f32>; 4] = [None; 4];
        self.cascade_element(dom, node_id, elem, ancestor_mask, None, |action| {
            apply_compiled_action_direct(
                action,
                ctx,
                &mut out,
                &mut border_visible,
                &mut explicit_borders,
            );
        });
        finalize_direct_borders(&mut out, &border_visible, &explicit_borders);
        out
    }

    /// Single-probe tree-walk resolution for [`crate::layout::LayoutEngine`]:
    /// resolves `input.node_id`'s [`ResolvedTaffyStyle`] using pre-collected
    /// parent candidate entries (`input.parent_cand_range` inside
    /// `parent_cand_buf`) while simultaneously accumulating `input.elem`'s own
    /// [`AncestorMask`] contribution and appending its direct-parent child
    /// candidates to `parent_cand_buf` (even on currently-empty leaves so
    /// incremental child appends inherit exact ancestor masks and parent rules).
    pub(crate) fn resolve_element_for_tree(
        &self,
        input: TreeResolveInput<'_>,
        parent_cand_buf: &mut Vec<u32>,
    ) -> (ResolvedTaffyStyle, AncestorMask) {
        let mut out = ResolvedTaffyStyle::default();
        let mut border_visible: [Option<bool>; 4] = [None; 4];
        let mut explicit_borders: [Option<f32>; 4] = [None; 4];
        let mut elem_mask = AncestorMask::EMPTY;
        self.cascade_element(
            input.dom,
            input.node_id,
            input.elem,
            input.ancestor_mask,
            Some(TreeProbeCtx {
                parent_cand_range: input.parent_cand_range,
                parent_cand_buf,
                elem_mask: &mut elem_mask,
            }),
            |action| {
                apply_compiled_action_direct(
                    action,
                    input.ctx,
                    &mut out,
                    &mut border_visible,
                    &mut explicit_borders,
                );
            },
        );
        finalize_direct_borders(&mut out, &border_visible, &explicit_borders);
        (out, elem_mask)
    }

    /// Feed the winning keyword and length declarations of `input.node_id` to
    /// `apply`, for a walk over the tree that reads other properties than the
    /// layout does. Returns the ancestor mask that the element adds for its
    /// children, whose parent candidates go to `parent_cand_buf`.
    pub(crate) fn winning_values(
        &self,
        input: TreeResolveInput<'_>,
        parent_cand_buf: &mut Vec<u32>,
        mut apply: impl FnMut(&PropertyId, &CssValue),
    ) -> AncestorMask {
        let mut elem_mask = AncestorMask::EMPTY;
        self.cascade_element(
            input.dom,
            input.node_id,
            input.elem,
            input.ancestor_mask,
            Some(TreeProbeCtx {
                parent_cand_range: input.parent_cand_range,
                parent_cand_buf,
                elem_mask: &mut elem_mask,
            }),
            |action| {
                if let CompiledDeclAction::Standard { props, .. } = action {
                    for (property, value) in props {
                        apply(property, value);
                    }
                }
            },
        );
        elem_mask
    }

    /// Shared zero-HashMap stack cascade core feeding every winning
    /// [`CompiledDeclAction`] in ascending `(rank, longhand_priority, prop)`
    /// order to `apply`.
    fn cascade_element(
        &self,
        dom: &Dom,
        node_id: NodeId,
        elem: &ElementData,
        ancestor_mask: AncestorMask,
        mut tree_ctx: Option<TreeProbeCtx<'_>>,
        mut apply: impl FnMut(&CompiledDeclAction),
    ) {
        let inline_decls: Vec<(CompiledDecl, IndexCascadeRank)>;
        let mut winners = Winners::new();
        let mut style_attr: Option<&str> = None;

        if !self.entries.is_empty()
            && let Some(dom_el) = DomElement::new(dom, node_id)
        {
            let mut consider = |bucket: &[u32]| {
                for &entry_idx in bucket {
                    let entry = &self.entries[entry_idx as usize];
                    if !entry.trivial_bucket_match
                        && (!ancestor_mask.contains_all(entry.required_ancestor_mask)
                            || !matches_selector(&dom_el, &entry.selector))
                    {
                        continue;
                    }
                    for decl in entry.decls.iter() {
                        let rank = layout_rank(
                            decl.important,
                            false,
                            entry.layer_rank,
                            (entry.spec_a, entry.spec_b, entry.spec_c),
                            entry.source_order,
                        );
                        winners.offer(decl, rank);
                    }
                }
            };

            let collect_children = tree_ctx.is_some();
            let has_id = !self.by_id.is_empty();
            let has_cls = !self.by_class.is_empty();
            let has_attr = !self.by_attr.is_empty();
            let has_attr_exact = collect_children && self.ancestor_filter.has_attr_exact();

            let mut on_slot = |slot: KeySlot, tc: &mut Option<TreeProbeCtx<'_>>| {
                if !slot.subject.is_empty() {
                    consider(self.bucket_slice(slot.subject));
                }
                if collect_children && let Some(tc) = tc.as_mut() {
                    if let Some(bit) = slot.anc_exact {
                        tc.elem_mask.set_bit(bit);
                    }
                    if let Some(bits) = slot.anc_overflow {
                        tc.elem_mask.set_overflow_bits(bits);
                    }
                    if !slot.parent.is_empty() {
                        tc.parent_cand_buf
                            .extend_from_slice(self.bucket_slice(slot.parent));
                    }
                }
            };

            for attr in &elem.attrs {
                let name = attr.name.local.as_str();
                if name.eq_ignore_ascii_case("class") {
                    if has_cls {
                        for cls in split_ascii_whitespace(&attr.value) {
                            if let Some(&slot) = self.by_class.get(cls) {
                                on_slot(slot, &mut tree_ctx);
                            }
                        }
                    }
                } else if name.eq_ignore_ascii_case("style") {
                    style_attr = Some(attr.value.as_str());
                } else if name.eq_ignore_ascii_case("id")
                    && has_id
                    && let Some(&slot) = self.by_id.get(attr.value.as_str())
                {
                    on_slot(slot, &mut tree_ctx);
                }
                if has_attr && let Some(slot) = lookup_ci_slot(&self.by_attr, name) {
                    on_slot(slot, &mut tree_ctx);
                }
                if has_attr_exact && let Some(tc) = tree_ctx.as_mut() {
                    self.ancestor_filter
                        .apply_attr_exact(name, &attr.value, tc.elem_mask);
                }
            }

            if !self.by_tag.is_empty()
                && let Some(slot) = lookup_ci_slot(&self.by_tag, elem.name.local.as_str())
            {
                on_slot(slot, &mut tree_ctx);
            }

            if let Some(tc) = tree_ctx {
                let (p_start, p_len) = tc.parent_cand_range;
                if p_len > 0 {
                    consider(&tc.parent_cand_buf[p_start..p_start + p_len]);
                }
            } else if self.has_parent_buckets
                && let Some(parent_el) = dom_el.parent_element()
                && let Some(parent_elem) = dom.get(parent_el.id).and_then(|n| n.as_element())
            {
                for attr in &parent_elem.attrs {
                    let name = attr.name.local.as_str();
                    if has_cls && name.eq_ignore_ascii_case("class") {
                        for cls in split_ascii_whitespace(&attr.value) {
                            if let Some(&slot) = self.by_class.get(cls)
                                && !slot.parent.is_empty()
                            {
                                consider(self.bucket_slice(slot.parent));
                            }
                        }
                    } else if has_id
                        && name.eq_ignore_ascii_case("id")
                        && let Some(&slot) = self.by_id.get(attr.value.as_str())
                        && !slot.parent.is_empty()
                    {
                        consider(self.bucket_slice(slot.parent));
                    }
                    if has_attr
                        && let Some(slot) = lookup_ci_slot(&self.by_attr, name)
                        && !slot.parent.is_empty()
                    {
                        consider(self.bucket_slice(slot.parent));
                    }
                }
                if !self.by_tag.is_empty()
                    && let Some(slot) =
                        lookup_ci_slot(&self.by_tag, parent_elem.name.local.as_str())
                    && !slot.parent.is_empty()
                {
                    consider(self.bucket_slice(slot.parent));
                }
            }

            if !self.root_only.is_empty()
                && dom.get(node_id).and_then(|n| n.parent).is_some_and(|p| {
                    matches!(dom.get(p).map(|n| &n.data), Some(NodeData::Document))
                })
            {
                consider(&self.root_only);
            }
            if !self.universal.is_empty() {
                consider(&self.universal);
            }
        } else {
            style_attr = elem
                .attrs
                .iter()
                .find(|a| a.name.local.eq_ignore_ascii_case("style"))
                .map(|a| a.value.as_str());
        }

        if let Some(raw_style) = style_attr {
            inline_decls = compile_inline_style(raw_style);
            for (decl, rank) in &inline_decls {
                winners.offer(decl, *rank);
            }
        }
        winners.for_each(&mut apply);
    }
}

/// The declaration that wins for each property of one element.
struct Winners<'a> {
    best: [Option<(IndexCascadeRank, &'a CompiledDeclAction)>; LayoutProp::COUNT],
    /// The properties that have a winner, in the order of their first one.
    present: [u8; LayoutProp::COUNT],
    len: usize,
}

impl<'a> Winners<'a> {
    /// Inlined, as every element of a page needs one: it is made where it is
    /// used and never copied.
    #[inline(always)]
    fn new() -> Self {
        Self {
            best: [None; LayoutProp::COUNT],
            present: [0; LayoutProp::COUNT],
            len: 0,
        }
    }

    /// Let `decl` win if nothing of a higher `rank` was there before it.
    #[inline]
    fn offer(&mut self, decl: &'a CompiledDecl, rank: IndexCascadeRank) {
        let best = &mut self.best[decl.prop as usize];
        match best {
            Some((best_rank, _)) if rank < *best_rank => return,
            Some(_) => {}
            None => {
                self.present[self.len] = decl.prop as u8;
                self.len += 1;
            }
        }
        *best = Some((rank, &decl.action));
    }

    /// Feed the winners to `apply`, the weakest first, a shorthand before its
    /// longhands.
    fn for_each(&mut self, apply: &mut impl FnMut(&CompiledDeclAction)) {
        let present = &mut self.present[..self.len];
        present.sort_unstable_by_key(|&prop| {
            let rank = self.best[prop as usize].map(|(rank, _)| rank);
            let priority = LayoutProp::ALL[prop as usize].longhand_priority();
            (rank, priority, prop)
        });
        for &prop in present.iter() {
            if let Some((_, action)) = self.best[prop as usize] {
                apply(action);
            }
        }
    }
}

/// The declarations of a `style` attribute that matter here, with their ranks.
fn compile_inline_style(raw_style: &str) -> Vec<(CompiledDecl, IndexCascadeRank)> {
    let (decls, _) = parse_declaration_list(raw_style);
    let compiled = decls.iter().enumerate().filter_map(|(idx, decl)| {
        LayoutProp::from_name(decl.name)?;
        let raw = format_component_values(&decl.value);
        let compiled = compile_layout_decl(decl.name, &raw, decl.important)?;
        let rank = layout_rank(
            compiled.important,
            true,
            sheet_cache::UNLAYERED_RANK,
            (0, 0, 0),
            idx as u32,
        );
        Some((compiled, rank))
    });
    compiled.collect()
}

#[inline]
fn lookup_ci_slot(map: &FastMap<Box<str>, KeySlot>, key: &str) -> Option<KeySlot> {
    if let Some(&slot) = map.get(key) {
        return Some(slot);
    }
    if key.bytes().any(|b| b.is_ascii_uppercase()) {
        return map.get(key.to_ascii_lowercase().as_str()).copied();
    }
    None
}
