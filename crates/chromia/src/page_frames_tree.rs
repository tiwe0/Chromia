//! Frame tree discovery, DOM element counting, iframe bounding-rect
//! extraction, and async materialization helpers for [`crate::page_frames`].

use std::collections::HashMap;
use std::time::Duration;

use deno_core::v8;

use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::iframe::ChildIframe;
use crate::js_runtime::extensions::fetch_ext::FetchState;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom};
use crate::js_runtime::webidl::dom::element_layout::compute_element_rect_and_offsets;
use crate::js_runtime::webidl::dom::iframe_realm::frame_bridge::{self, FrameSrcClass};
use crate::js_runtime::webidl::navigation;
use crate::net::HttpClient;
use crate::page::Page;
use crate::page_eval::DEFAULT_EVAL_TIMEOUT;
use crate::page_frames::{FrameError, FrameInfo, FrameRect, FrameTarget};
use crate::stealth::StealthProfile;

/// Maximum nested iframe traversal depth to guard against cyclic/pathological trees.
pub(crate) const MAX_FRAME_DEPTH: usize = 8;
/// Upper bound on materialized `ChildIframe` isolates per page (V8 requires
/// LIFO drop order, so superseded isolates stay stacked until `Page::drop`).
const MAX_CHILD_ISOLATES: usize = 32;

#[derive(Debug, Clone)]
pub(crate) struct DiscoveredFrame {
    pub(crate) info: FrameInfo,
    /// Full ancestor-to-self `<iframe>` node-id chain from the top-level
    /// document (length 1 for top-level iframes, >1 for nested same-origin).
    pub(crate) iframe_chain: Vec<u32>,
    pub(crate) offset_x: f64,
    pub(crate) offset_y: f64,
    pub(crate) src_class: FrameSrcClass,
}

pub(crate) struct ChildMeta {
    /// Live `location.href` (or spawn `src` URL fallback).
    pub(crate) live_url: String,
    pub(crate) raw_html: Option<String>,
    pub(crate) element_count: usize,
}

pub(crate) fn count_elements_in_doc(dom: &Dom, doc_id: NodeId) -> usize {
    let mut count = 0usize;
    let mut stack = Vec::new();
    if let Some(root) = dom.get(doc_id) {
        let mut child = root.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > 200_000 {
            break;
        }
        let Some(node) = dom.get(nid) else {
            continue;
        };
        if matches!(node.data, NodeData::Element(_)) {
            count += 1;
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    count
}

pub(crate) fn collect_direct_doc_iframes(dom: &Dom, doc_id: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack = Vec::new();
    if let Some(root) = dom.get(NodeId::from_raw(doc_id)) {
        let mut child = root.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > 200_000 {
            break;
        }
        let Some(node) = dom.get(nid) else {
            continue;
        };
        if let Some(el) = node.as_element()
            && el.name.local.eq_ignore_ascii_case("iframe")
        {
            out.push(nid.to_raw());
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    out
}

fn parse_html_dim_attr(scope: &v8::PinScope, node_id: u32, attr: &str) -> Option<f64> {
    let raw = with_dom(scope, |dom| get_attr(dom, node_id, attr)).flatten()?;
    let trimmed = raw.trim().trim_end_matches("px").trim();
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

pub(crate) fn read_frame_rect(scope: &v8::PinScope, iframe_node_id: u32) -> FrameRect {
    let m = compute_element_rect_and_offsets(scope, iframe_node_id);
    let width = if m.width > 0.0 {
        m.width
    } else {
        parse_html_dim_attr(scope, iframe_node_id, "width").unwrap_or(m.width)
    };
    let height = if m.height > 0.0 {
        m.height
    } else {
        parse_html_dim_attr(scope, iframe_node_id, "height").unwrap_or(m.height)
    };
    FrameRect {
        x: m.x,
        y: m.y,
        width,
        height,
    }
}

pub(crate) fn make_frame_id(parent_frame_id: Option<&str>, node_id: u32) -> String {
    match parent_frame_id {
        Some(parent) => format!("{parent}.{node_id}"),
        None => format!("frame-{node_id}"),
    }
}

pub(crate) fn enumerate_doc_frames(
    scope: &mut v8::PinScope,
    doc_id: u32,
    parent_frame_id: Option<&str>,
    parent_chain: &[u32],
    parent_offset: (f64, f64),
    depth: usize,
    child_meta: &HashMap<(u32, String), ChildMeta>,
    out: &mut Vec<DiscoveredFrame>,
) {
    if depth >= MAX_FRAME_DEPTH {
        return;
    }
    let iframe_ids =
        with_dom(scope, |dom| collect_direct_doc_iframes(dom, doc_id)).unwrap_or_default();

    for nid in iframe_ids {
        let Some(src_class) = frame_bridge::classify_iframe_node(scope, nid) else {
            continue;
        };
        let (name, id_attr, src) = frame_bridge::read_iframe_attrs(scope, nid);
        let rect = read_frame_rect(scope, nid);
        let abs_offset = (parent_offset.0 + rect.x, parent_offset.1 + rect.y);
        let frame_id = make_frame_id(parent_frame_id, nid);
        let mut chain = Vec::with_capacity(parent_chain.len() + 1);
        chain.extend_from_slice(parent_chain);
        chain.push(nid);
        let meta_key = (nid, src_class.resolved_url().to_string());

        if src_class.is_same_origin() {
            let expected_src = match &src_class {
                FrameSrcClass::SameOriginUrl(u) => Some(u.as_str()),
                _ => None,
            };
            let preloaded = child_meta
                .get(&meta_key)
                .and_then(|m| m.raw_html.as_deref());
            let already = frame_bridge::is_same_origin_materialized(scope, nid, expected_src);
            // Never trigger blocking `op_net_fetch_sync` (which uses ScriptSrcElem
            // CSP and poisons `PRIV_IFRAME_ANCHOR` on empty responses) during sync
            // enumeration; unmaterialized `SameOriginUrl` frames without preloaded
            // HTML are prefetched asynchronously by `list_frames_async` / `resolve_frame_async`.
            let can_materialize_sync = already || preloaded.is_some() || expected_src.is_none();

            let (child_doc_id, live_url, element_count) = if can_materialize_sync {
                let did = frame_bridge::ensure_same_origin_doc_id(scope, nid, preloaded);
                let live_url =
                    frame_bridge::with_same_origin_context(scope, nid, preloaded, |cs| {
                        navigation::current_href(cs)
                    })
                    .unwrap_or_else(|| src_class.resolved_url().to_string());
                let count = did
                    .and_then(|d| {
                        with_dom(scope, |dom| count_elements_in_doc(dom, NodeId::from_raw(d)))
                    })
                    .unwrap_or(0);
                (did, live_url, count)
            } else {
                (None, src_class.resolved_url().to_string(), 0)
            };

            let index = out.len();
            out.push(DiscoveredFrame {
                info: FrameInfo {
                    frame_id: frame_id.clone(),
                    index,
                    name,
                    id_attr,
                    url: live_url,
                    src,
                    same_origin: true,
                    parent_frame_id: parent_frame_id.map(str::to_string),
                    element_count,
                    rect,
                },
                iframe_chain: chain.clone(),
                offset_x: abs_offset.0,
                offset_y: abs_offset.1,
                src_class,
            });
            if let Some(did) = child_doc_id
                && depth + 1 < MAX_FRAME_DEPTH
            {
                let _ = frame_bridge::with_same_origin_context(scope, nid, preloaded, |cs| {
                    enumerate_doc_frames(
                        cs,
                        did,
                        Some(&frame_id),
                        &chain,
                        abs_offset,
                        depth + 1,
                        child_meta,
                        out,
                    );
                });
            }
        } else {
            let (url, element_count) = match child_meta.get(&meta_key) {
                Some(meta) => (meta.live_url.clone(), meta.element_count),
                None => (src_class.resolved_url().to_string(), 0),
            };
            let index = out.len();
            out.push(DiscoveredFrame {
                info: FrameInfo {
                    frame_id,
                    index,
                    name,
                    id_attr,
                    url,
                    src,
                    same_origin: false,
                    parent_frame_id: parent_frame_id.map(str::to_string),
                    element_count,
                    rect,
                },
                iframe_chain: chain,
                offset_x: abs_offset.0,
                offset_y: abs_offset.1,
                src_class,
            });
        }
    }
}

pub(crate) fn frame_matches_filters(info: &FrameInfo, target: &FrameTarget) -> bool {
    if let Some(ref want_id) = target.frame_id
        && info.frame_id != *want_id
    {
        return false;
    }
    if let Some(ref want_name) = target.name
        && info.name.as_deref() != Some(want_name.as_str())
    {
        return false;
    }
    if let Some(ref sub) = target.url_substring {
        let url_hit = info.url.contains(sub.as_str());
        let src_hit = info
            .src
            .as_deref()
            .is_some_and(|s| s.contains(sub.as_str()));
        if !url_hit && !src_hit {
            return false;
        }
    }
    if let Some(want_idx) = target.index
        && info.index != want_idx
    {
        return false;
    }
    true
}

impl Page {
    pub(crate) fn snapshot_child_meta(&mut self) -> HashMap<(u32, String), ChildMeta> {
        let mut map = HashMap::with_capacity(self.children.len());
        for child in &mut self.children {
            let live_href = child
                .event_loop
                .runtime_mut()
                .with_scope(navigation::current_href);
            let url = if !live_href.is_empty() && live_href != "about:blank" {
                live_href
            } else if !child.url.is_empty() {
                child.url.clone()
            } else {
                "about:blank".to_string()
            };
            let element_count = {
                let op_state = child.event_loop.runtime_mut().op_state();
                let borrowed = op_state.borrow();
                borrowed
                    .try_borrow::<DomState>()
                    .map(|ds| count_elements_in_doc(&ds.dom, NodeId::DOCUMENT))
                    .unwrap_or(0)
            };
            map.insert(
                (child.node_id.to_raw(), child.url.clone()),
                ChildMeta {
                    live_url: url,
                    raw_html: child.raw_html.clone(),
                    element_count,
                },
            );
        }
        map
    }

    pub(crate) fn extract_client_and_profile(
        &mut self,
    ) -> (Option<HttpClient>, Option<StealthProfile>) {
        let op_state = self.event_loop.runtime_mut().op_state();
        let borrowed = op_state.borrow();
        let client = borrowed
            .try_borrow::<FetchState>()
            .and_then(|fs| fs.client.clone());
        let profile = borrowed
            .try_borrow::<StealthState>()
            .and_then(|ss| ss.profile.clone())
            .or_else(|| {
                borrowed
                    .try_borrow::<DomState>()
                    .and_then(|ds| ds.stealth_profile.clone())
            });
        (client, profile)
    }

    pub(crate) fn discover_frames_sync(&mut self) -> Vec<DiscoveredFrame> {
        let child_meta = self.snapshot_child_meta();
        self.event_loop.runtime_mut().with_scope(|scope| {
            let mut out = Vec::new();
            enumerate_doc_frames(
                scope,
                NodeId::DOCUMENT.to_raw(),
                None,
                &[],
                (0.0, 0.0),
                0,
                &child_meta,
                &mut out,
            );
            out
        })
    }

    async fn prefetch_same_origin_html(&mut self, node_id: u32, url: &str) -> Option<String> {
        // Enforce `frame-src` CSP (falls back to `child-src` then `default-src`)
        // matching `ChildIframe::from_url` so blocked iframes are never fetched.
        if let Ok(parsed_url) = url::Url::parse(url)
            && let Err(violated) = crate::js_runtime::extensions::fetch_ext::check_csp(
                crate::net::csp::Directive::FrameSrc,
                &parsed_url,
                None,
                false,
            )
        {
            tracing::debug!(url = %url, directive = %violated, "[csp] refused same-origin iframe");
            return None;
        }
        if let Some(cached) = self
            .children
            .iter()
            .rev()
            .find(|c| c.node_id.to_raw() == node_id && c.url == url)
            .and_then(|c| c.raw_html.clone())
        {
            return Some(cached);
        }
        let (client, _) = self.extract_client_and_profile();
        let resp = client?.get(url).await.ok()?;
        if !resp.ok() {
            return None;
        }
        let text = resp.text();
        (!text.trim().is_empty()).then_some(text)
    }

    pub(crate) async fn ensure_same_origin_materialized_async(
        &mut self,
        parent_chain: &[u32],
        node_id: u32,
        src_class: &FrameSrcClass,
    ) -> Result<u32, FrameError> {
        let expected_src = match src_class {
            FrameSrcClass::SameOriginUrl(u) => Some(u.as_str()),
            _ => None,
        };
        let already = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| {
                frame_bridge::with_same_origin_chain(scope, parent_chain, |cs| {
                    frame_bridge::is_same_origin_materialized(cs, node_id, expected_src)
                })
            })
            .unwrap_or(false);
        let preloaded: Option<String> =
            if !already && let FrameSrcClass::SameOriginUrl(url) = src_class {
                // Always supply `Some(...)` (using `""` when CSP-blocked/failed/empty)
                // so `realm_init` never falls back to a duplicate blocking `op_net_fetch_sync`.
                Some(
                    self.prefetch_same_origin_html(node_id, url)
                        .await
                        .unwrap_or_default(),
                )
            } else {
                None
            };
        let doc_id = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| {
                frame_bridge::with_same_origin_chain(scope, parent_chain, |cs| {
                    frame_bridge::ensure_same_origin_doc_id(cs, node_id, preloaded.as_deref())
                })
                .flatten()
            })
            .ok_or_else(|| {
                FrameError::Engine(format!("failed to materialize same-origin frame-{node_id}"))
            })?;
        if !already {
            let _ = self
                .event_loop
                .run_until_idle(Duration::from_millis(50))
                .await;
        }
        Ok(doc_id)
    }

    async fn spawn_cross_origin_child(
        &mut self,
        node_id: u32,
        resolved_url: &str,
    ) -> Result<ChildIframe, FrameError> {
        if !(resolved_url.starts_with("http://") || resolved_url.starts_with("https://")) {
            return Err(FrameError::FrameNotFound(format!(
                "cross-origin frame at '{resolved_url}' has no active runtime"
            )));
        }
        let (client, profile) = self.extract_client_and_profile();
        let Some(client) = client else {
            return Err(FrameError::FrameNotFound(format!(
                "cross-origin frame at '{resolved_url}' is unavailable (no HTTP client)"
            )));
        };
        Box::pin(ChildIframe::from_url(
            NodeId::from_raw(node_id),
            resolved_url,
            &client,
            profile.as_ref(),
            DEFAULT_EVAL_TIMEOUT,
        ))
        .await
        .map_err(|e| {
            FrameError::FrameNotFound(format!(
                "failed to materialize cross-origin frame '{resolved_url}': {e}"
            ))
        })
    }

    pub(crate) async fn ensure_cross_origin_child_idx(
        &mut self,
        node_id: u32,
        resolved_url: &str,
    ) -> Result<usize, FrameError> {
        if let Some(pos) = self
            .children
            .iter()
            .rposition(|c| c.node_id.to_raw() == node_id && c.url == resolved_url)
        {
            return Ok(pos);
        }
        if self.children.len() >= MAX_CHILD_ISOLATES {
            return Err(FrameError::Engine(format!(
                "cross-origin iframe isolate limit ({MAX_CHILD_ISOLATES}) exceeded"
            )));
        }
        // Always append at the top of `self.children` (never overwrite mid-Vec)
        // to preserve V8's mandatory LIFO isolate creation/drop order (`Page::drop`
        // pops `self.children` in reverse).
        let child = self.spawn_cross_origin_child(node_id, resolved_url).await?;
        self.children.push(child);
        Ok(self.children.len() - 1)
    }

    pub(crate) async fn prefetch_unmaterialized_same_origin_tree(&mut self) {
        let mut docs_to_scan: Vec<(u32, Vec<u32>)> = vec![(NodeId::DOCUMENT.to_raw(), Vec::new())];
        for _ in 0..MAX_FRAME_DEPTH {
            if docs_to_scan.is_empty() {
                break;
            }
            let current_docs = std::mem::take(&mut docs_to_scan);
            let candidates: Vec<(Vec<u32>, u32, FrameSrcClass)> =
                self.event_loop.runtime_mut().with_scope(|scope| {
                    let mut list = Vec::new();
                    for (doc_id, parent_chain) in current_docs {
                        let _ = frame_bridge::with_same_origin_chain(scope, &parent_chain, |cs| {
                            let ids = with_dom(cs, |dom| collect_direct_doc_iframes(dom, doc_id))
                                .unwrap_or_default();
                            for nid in ids {
                                if let Some(cls) = frame_bridge::classify_iframe_node(cs, nid)
                                    && cls.is_same_origin()
                                {
                                    list.push((parent_chain.clone(), nid, cls));
                                }
                            }
                        });
                    }
                    list
                });
            for (parent_chain, nid, cls) in candidates {
                if let Ok(child_doc_id) = self
                    .ensure_same_origin_materialized_async(&parent_chain, nid, &cls)
                    .await
                {
                    let mut next_chain = parent_chain;
                    next_chain.push(nid);
                    docs_to_scan.push((child_doc_id, next_chain));
                }
            }
        }
    }
}
