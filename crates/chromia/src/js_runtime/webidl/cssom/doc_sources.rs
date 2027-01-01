//! Live DOM-ordered stylesheet source reconciliation and collection for
//! `DomState::ensure_doc_rules`.
//!
//! Binds both initial `<style>` elements and initial `<link rel="stylesheet">`
//! elements to their original `DomState::stylesheets` slots in exact tree order
//! so moving, removing, or editing any `<style>` (even across interleaved
//! `<link>` tags) preserves exact live DOM cascade order while keeping CSSOM
//! `insertRule`/`deleteRule` mutations synchronized.

use std::collections::HashMap;

use crate::dom::Dom;
use crate::dom::node::NodeId;
use crate::js_runtime::webidl::cssom::media_query::{MediaEnv, eval_media_query_with_env};

const MAX_STYLE_WALK: usize = 200_000;

/// Live DOM stylesheet element encountered in tree order.
pub(crate) enum DocStyleNode {
    Style {
        id: NodeId,
        media: Option<String>,
        css: String,
    },
    Link {
        id: NodeId,
        media: Option<String>,
    },
}

/// Borrowed `DomState` fields used to resolve live document CSS sources.
pub(crate) struct DocSourceInputs<'a> {
    pub dom: &'a Dom,
    pub stylesheets: &'a [String],
    pub initial_style_nodes: &'a HashMap<u32, String>,
    pub initial_sheet_owners: &'a [Option<u32>],
    pub initial_node_to_sheet_idx: &'a HashMap<u32, usize>,
}

/// Collect all `<style>` and `<link rel="stylesheet" href="...">` elements
/// under `root_doc` in exact tree order (skipping inert `<template>` and
/// `<noscript>` subtrees).
pub(crate) fn collect_doc_style_nodes(dom: &Dom, root_doc: NodeId) -> Vec<DocStyleNode> {
    let mut out = Vec::new();
    let mut stack = Vec::new();
    if let Some(root) = dom.get(root_doc) {
        let mut child = root.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > MAX_STYLE_WALK {
            break;
        }
        let Some(node) = dom.get(nid) else {
            continue;
        };
        if let Some(el) = node.as_element() {
            if el.name.local.eq_ignore_ascii_case("template")
                || el.name.local.eq_ignore_ascii_case("noscript")
            {
                continue;
            }
            if el.name.local.eq_ignore_ascii_case("style") {
                let media = el
                    .attrs
                    .iter()
                    .find(|a| a.name.local.eq_ignore_ascii_case("media"))
                    .map(|a| a.value.clone());
                out.push(DocStyleNode::Style {
                    id: nid,
                    media,
                    css: dom.text_content(nid),
                });
                continue;
            }
            if el.name.local.eq_ignore_ascii_case("link") {
                let rel = el
                    .attrs
                    .iter()
                    .find(|a| a.name.local.eq_ignore_ascii_case("rel"))
                    .map(|a| a.value.as_str());
                let href = el
                    .attrs
                    .iter()
                    .find(|a| a.name.local.eq_ignore_ascii_case("href"))
                    .map(|a| a.value.trim());
                if let (Some(r), Some(h)) = (rel, href)
                    && !h.is_empty()
                    && r.to_ascii_lowercase().contains("stylesheet")
                {
                    let media = el
                        .attrs
                        .iter()
                        .find(|a| a.name.local.eq_ignore_ascii_case("media"))
                        .map(|a| a.value.clone());
                    out.push(DocStyleNode::Link { id: nid, media });
                }
                continue;
            }
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    out
}

/// Reconcile initial `<style>` and `<link rel="stylesheet">` elements in
/// `NodeId::DOCUMENT` against `stylesheets` once after page load.
///
/// Pass 1 anchors initial `<style>` nodes by exact CSS match in DOM order.
/// Pass 2 binds `<link rel="stylesheet">` nodes between consecutive `<style>`
/// anchors 1-to-1 when the segment counts match; any unmatched `<link>` slots
/// (e.g. failed fetches or direct test pushes) stay unowned (`None`) and fall
/// back safely to positional interleaving.
pub(crate) fn reconcile_initial_owners(
    dom: &Dom,
    stylesheets: &[String],
    initial_sheet_owners: &mut Vec<Option<u32>>,
    initial_node_to_sheet_idx: &mut HashMap<u32, usize>,
    initial_style_nodes: &mut HashMap<u32, String>,
) {
    if stylesheets.is_empty() {
        return;
    }
    *initial_sheet_owners = vec![None; stylesheets.len()];
    let nodes = collect_doc_style_nodes(dom, NodeId::DOCUMENT);

    let mut anchors: Vec<(usize, usize)> = Vec::new();
    let mut search_from = 0usize;
    for (node_pos, node) in nodes.iter().enumerate() {
        let DocStyleNode::Style { id, css, .. } = node else {
            continue;
        };
        let found = (search_from..stylesheets.len())
            .find(|&i| initial_sheet_owners[i].is_none() && stylesheets[i] == *css)
            .or_else(|| {
                (0..search_from)
                    .find(|&i| initial_sheet_owners[i].is_none() && stylesheets[i] == *css)
            });
        if let Some(pos) = found {
            let raw = id.to_raw();
            initial_sheet_owners[pos] = Some(raw);
            initial_node_to_sheet_idx.insert(raw, pos);
            initial_style_nodes.insert(raw, css.clone());
            search_from = pos + 1;
            anchors.push((node_pos, pos));
        }
    }

    let all_links: Vec<NodeId> = nodes
        .iter()
        .filter_map(|n| match n {
            DocStyleNode::Link { id, .. } => Some(*id),
            DocStyleNode::Style { .. } => None,
        })
        .collect();
    let all_unowned: Vec<usize> = (0..stylesheets.len())
        .filter(|&i| initial_sheet_owners[i].is_none())
        .collect();
    if !all_links.is_empty() && all_links.len() == all_unowned.len() {
        // Handles both `page.rs` (`[inline..., external...]`) and interleaved
        // `iframe.rs` layouts: external sheets in `stylesheets` preserve exact
        // DOM `<link rel="stylesheet">` order.
        for (link_id, sheet_idx) in all_links.into_iter().zip(all_unowned) {
            let raw = link_id.to_raw();
            initial_sheet_owners[sheet_idx] = Some(raw);
            initial_node_to_sheet_idx.insert(raw, sheet_idx);
        }
        return;
    }

    let mut prev_node_end = 0usize;
    let mut prev_sheet_end = 0usize;
    for &(anchor_node, anchor_sheet) in anchors
        .iter()
        .chain(std::iter::once(&(nodes.len(), stylesheets.len())))
    {
        if anchor_node >= prev_node_end && anchor_sheet >= prev_sheet_end {
            let seg_links: Vec<NodeId> = nodes[prev_node_end..anchor_node]
                .iter()
                .filter_map(|n| match n {
                    DocStyleNode::Link { id, .. } => Some(*id),
                    DocStyleNode::Style { .. } => None,
                })
                .collect();
            let seg_unowned: Vec<usize> = (prev_sheet_end..anchor_sheet)
                .filter(|&i| initial_sheet_owners[i].is_none())
                .collect();
            if seg_links.len() == seg_unowned.len() {
                for (link_id, sheet_idx) in seg_links.into_iter().zip(seg_unowned) {
                    let raw = link_id.to_raw();
                    initial_sheet_owners[sheet_idx] = Some(raw);
                    initial_node_to_sheet_idx.insert(raw, sheet_idx);
                }
            }
        }
        prev_node_end = anchor_node.saturating_add(1);
        prev_sheet_end = anchor_sheet.saturating_add(1);
    }
}

/// Collect active CSS sources for `root_doc` in exact live DOM tree order.
pub(crate) fn collect_active_sources(
    inp: &DocSourceInputs<'_>,
    root_doc: NodeId,
    media_env: &MediaEnv,
) -> Vec<String> {
    let live_nodes = collect_doc_style_nodes(inp.dom, root_doc);
    if root_doc != NodeId::DOCUMENT {
        return live_nodes
            .into_iter()
            .filter_map(|node| match node {
                DocStyleNode::Style { media, css, .. } => {
                    if let Some(m) = media.as_deref()
                        && !m.trim().is_empty()
                        && !eval_media_query_with_env(media_env, m)
                    {
                        return None;
                    }
                    Some(css)
                }
                DocStyleNode::Link { .. } => None,
            })
            .collect();
    }

    let mut live_resolved: Vec<(Option<usize>, String)> = Vec::with_capacity(live_nodes.len());
    let mut last_init_pos: Option<usize> = None;
    for node in live_nodes {
        match node {
            DocStyleNode::Style { id, media, css } => {
                if let Some(m) = media.as_deref()
                    && !m.trim().is_empty()
                    && !eval_media_query_with_env(media_env, m)
                {
                    continue;
                }
                let raw = id.to_raw();
                if let Some(&idx) = inp.initial_node_to_sheet_idx.get(&raw) {
                    let effective = if inp
                        .initial_style_nodes
                        .get(&raw)
                        .is_some_and(|orig| orig == &css)
                        && let Some(sheet_css) = inp.stylesheets.get(idx)
                    {
                        sheet_css.clone()
                    } else {
                        css
                    };
                    last_init_pos = Some(live_resolved.len());
                    live_resolved.push((Some(idx), effective));
                } else {
                    live_resolved.push((None, css));
                }
            }
            DocStyleNode::Link { id, media } => {
                if let Some(m) = media.as_deref()
                    && !m.trim().is_empty()
                    && !eval_media_query_with_env(media_env, m)
                {
                    continue;
                }
                let raw = id.to_raw();
                if let Some(&idx) = inp.initial_node_to_sheet_idx.get(&raw)
                    && let Some(sheet_css) = inp.stylesheets.get(idx)
                {
                    last_init_pos = Some(live_resolved.len());
                    live_resolved.push((Some(idx), sheet_css.clone()));
                }
            }
        }
    }

    let mut out = Vec::with_capacity(inp.stylesheets.len() + live_resolved.len());
    let is_unowned = |u: usize| inp.initial_sheet_owners.get(u).copied().flatten().is_none();
    if let Some(last_init) = last_init_pos {
        let mut next_unowned = 0usize;
        for (i, (orig_idx, css)) in live_resolved.into_iter().enumerate() {
            if let Some(idx) = orig_idx {
                while next_unowned < idx {
                    if is_unowned(next_unowned) {
                        out.push(inp.stylesheets[next_unowned].clone());
                    }
                    next_unowned += 1;
                }
                next_unowned = next_unowned.max(idx + 1);
            }
            out.push(css);
            if i == last_init {
                while next_unowned < inp.stylesheets.len() {
                    if is_unowned(next_unowned) {
                        out.push(inp.stylesheets[next_unowned].clone());
                    }
                    next_unowned += 1;
                }
            }
        }
    } else {
        let unowned = inp.stylesheets.iter().enumerate();
        out.extend(
            unowned
                .filter(|(i, _)| is_unowned(*i))
                .map(|(_, css)| css.clone()),
        );
        out.extend(live_resolved.into_iter().map(|(_, css)| css));
    }
    out
}
