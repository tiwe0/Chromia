//! File input injection (`DOM.setFileInputFiles`), layout metrics
//! (`Page.getLayoutMetrics`), frame tree (`Page.getFrameTree`), and
//! layout-backed paint-order hit-testing (`hit_test_element_at_point`),
//! factored out of `dom_geom.rs` to keep every file strictly under 800L.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use deno_core::v8;

use crate::cdp::dom_geom::resolve_raw_node_id;
use crate::cdp::runtime_state::origin_from_url;
use crate::cdp::types::{
    CdpFrameInfo, CdpFrameTree, LayoutMetrics, LayoutViewport, RectMetric, VisualViewport,
};
use crate::dom::node::NodeId;
use crate::dom_text::{has_hidden_or_display_none, is_skipped_tag};
use crate::host::HostError;
use crate::js_runtime::webidl::blob::{new_file, new_file_list};
use crate::js_runtime::webidl::builder::{get_prop, to_rust_string, v8_str};
use crate::js_runtime::webidl::dom::arena_ops::{has_attr, with_dom, with_dom_state};
use crate::js_runtime::webidl::dom::element_layout::with_computed_layout_for_node;
use crate::js_runtime::webidl::dom::forms::validity::is_disabled_or_in_disabled_fieldset;
use crate::js_runtime::webidl::dom::forms::{input_type_of, set_input_files_native};
use crate::js_runtime::webidl::dom::wrapper::wrap_node;
use crate::js_runtime::webidl::events::{dispatch_event_on, mark_event_trusted, new_event};
use crate::js_runtime::webidl::window_env::get_scroll_xy;
use crate::page::Page;
use crate::page_files::{InputFilePayload, MAX_UPLOAD_FILES, MAX_UPLOAD_TOTAL_BYTES};

/// `DOM.setFileInputFiles` — wired directly to native WebIDL `File` / `FileList`.
pub fn set_file_input_files(
    page: &mut Page,
    files: &[String],
    node_id: Option<i64>,
    backend_node_id: Option<i64>,
    object_id: Option<&str>,
) -> Result<(), HostError> {
    if files.len() > MAX_UPLOAD_FILES {
        return Err(HostError::InvalidConfig(format!(
            "too many files: {} exceeds maximum of {MAX_UPLOAD_FILES}",
            files.len()
        )));
    }
    let mut decoded = Vec::with_capacity(files.len());
    let mut total_bytes = 0usize;
    for path in files {
        let payload = InputFilePayload::from_path(path).map_err(HostError::from)?;
        let item = payload.decode_validated().map_err(HostError::from)?;
        total_bytes = total_bytes.saturating_add(item.bytes.len());
        if total_bytes > MAX_UPLOAD_TOTAL_BYTES {
            return Err(HostError::InvalidConfig(format!(
                "total upload size exceeds maximum of {MAX_UPLOAD_TOTAL_BYTES} bytes"
            )));
        }
        decoded.push(item);
    }

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0);

    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw = resolve_raw_node_id(scope, node_id, backend_node_id, object_id)?;
        let el = wrap_node(scope, raw)
            .ok_or_else(|| HostError::ElementNotFound("file input node unavailable".into()))?;
        let ty = input_type_of(scope, raw);
        if ty != "file" {
            return Err(HostError::InvalidConfig(format!(
                "target element is not <input type=\"file\"> (got type='{ty}')"
            )));
        }
        let is_disabled =
            with_dom(scope, |dom| is_disabled_or_in_disabled_fieldset(dom, raw)).unwrap_or(false);
        if is_disabled {
            return Err(HostError::InvalidConfig("file input is disabled".into()));
        }
        let is_multiple = with_dom(scope, |dom| has_attr(dom, raw, "multiple")).unwrap_or(false);
        if decoded.len() > 1 && !is_multiple {
            return Err(HostError::InvalidConfig(
                "file input does not have the 'multiple' attribute".into(),
            ));
        }
        let fakepath = decoded
            .first()
            .map(|f| format!("C:\\fakepath\\{}", f.name))
            .unwrap_or_default();

        let mut file_vals = Vec::with_capacity(decoded.len());
        for f in decoded {
            let fo = new_file(scope, f.bytes, f.name, f.mime_type, now_ms)
                .ok_or_else(|| HostError::Engine("failed to allocate File".into()))?;
            file_vals.push(fo.into());
        }
        let fl = new_file_list(scope, &file_vals)
            .ok_or_else(|| HostError::Engine("failed to allocate FileList".into()))?;
        set_input_files_native(scope, el, raw, fl, fakepath);

        for ev_type in ["input", "change"] {
            if let Some(ev) = new_event(scope, ev_type, true, false) {
                let _ = mark_event_trusted(scope, ev.into());
                let _ = dispatch_event_on(scope, el, ev);
            }
        }
        Ok(())
    })
}

/// `Page.getLayoutMetrics`
pub fn get_layout_metrics(page: &mut Page) -> LayoutMetrics {
    page.event_loop.runtime_mut().with_scope(|scope| {
        let global = scope.get_current_context().global(scope);
        let vw = get_prop(scope, global, "innerWidth")
            .and_then(|v| v.number_value(scope))
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1280.0);
        let vh = get_prop(scope, global, "innerHeight")
            .and_then(|v| v.number_value(scope))
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(720.0);
        let (sx, sy) = get_scroll_xy(scope);

        let (cw, ch) = with_computed_layout_for_node(scope, NodeId::DOCUMENT.to_raw(), |eng| {
            let (sw, sh) = eng.computed_scroll_size(NodeId::DOCUMENT);
            (sw.max(vw), sh.max(vh))
        })
        .unwrap_or((vw, vh));

        let layout_vp = LayoutViewport {
            page_x: sx,
            page_y: sy,
            client_width: vw,
            client_height: vh,
        };
        let visual_vp = VisualViewport {
            offset_x: 0.0,
            offset_y: 0.0,
            page_x: sx,
            page_y: sy,
            client_width: vw,
            client_height: vh,
            scale: 1.0,
            zoom: 1.0,
        };
        let content = RectMetric {
            x: 0.0,
            y: 0.0,
            width: cw,
            height: ch,
        };
        LayoutMetrics {
            layout_viewport: layout_vp,
            visual_viewport: visual_vp,
            content_size: content,
            css_layout_viewport: layout_vp,
            css_visual_viewport: visual_vp,
            css_content_size: content,
        }
    })
}

fn build_child_frames(
    parent_id: Option<&str>,
    by_parent: &HashMap<Option<String>, Vec<CdpFrameInfo>>,
    depth: usize,
) -> Vec<CdpFrameTree> {
    if depth >= 32 {
        return Vec::new();
    }
    let key = parent_id.map(str::to_string);
    let Some(list) = by_parent.get(&key) else {
        return Vec::new();
    };
    list.iter()
        .map(|info| CdpFrameTree {
            child_frames: build_child_frames(Some(&info.id), by_parent, depth + 1),
            frame: info.clone(),
        })
        .collect()
}

/// `Page.getFrameTree` (preserves arbitrarily nested iframes).
pub fn get_frame_tree(page: &mut Page) -> CdpFrameTree {
    let main_url = page.url().to_string();
    let discovered = page.discover_frames_sync();
    let mut by_parent: HashMap<Option<String>, Vec<CdpFrameInfo>> = HashMap::new();
    for f in discovered {
        let parent_key = f.info.parent_frame_id.clone();
        let cdp_parent = parent_key.clone().or_else(|| Some("main".to_string()));
        by_parent.entry(parent_key).or_default().push(CdpFrameInfo {
            id: f.info.frame_id,
            parent_id: cdp_parent,
            security_origin: origin_from_url(&f.info.url),
            url: f.info.url,
            name: f.info.name.unwrap_or_default(),
        });
    }
    let child_frames = build_child_frames(None, &by_parent, 0);

    CdpFrameTree {
        frame: CdpFrameInfo {
            id: "main".to_string(),
            parent_id: None,
            security_origin: origin_from_url(&main_url),
            url: main_url,
            name: String::new(),
        },
        child_frames,
    }
}

type PaintKey = Vec<(i8, i32, usize)>;

#[derive(Clone, Copy)]
struct HitStyleInfo {
    skip: bool,
    is_positioned: bool,
    creates_stacking_context: bool,
    stack_bucket: i8,
    z_index: i32,
}

fn read_hit_style_info(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> HitStyleInfo {
    let default = HitStyleInfo {
        skip: false,
        is_positioned: false,
        creates_stacking_context: false,
        stack_bucket: 0,
        z_index: 0,
    };
    let global = scope.get_current_context().global(scope);
    let Some(gcs) = get_prop(scope, global, "getComputedStyle")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return default;
    };
    v8::tc_scope!(let tc, scope);
    let Some(style) = gcs
        .call(tc, global.into(), &[el.into()])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return default;
    };
    let Some(gpv) = get_prop(tc, style, "getPropertyValue")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return default;
    };
    let read_prop = |scope: &mut v8::PinScope, name: &str| -> String {
        let Some(k) = v8_str(scope, name) else {
            return String::new();
        };
        v8::tc_scope!(let inner, scope);
        gpv.call(inner, style.into(), &[k.into()])
            .and_then(|v| to_rust_string(inner, v))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
    };

    let pe = read_prop(tc, "pointer-events");
    let vis = read_prop(tc, "visibility");
    let disp = read_prop(tc, "display");
    if pe == "none" || vis == "hidden" || vis == "collapse" || disp == "none" {
        return HitStyleInfo {
            skip: true,
            ..default
        };
    }
    let pos = read_prop(tc, "position");
    let is_positioned = matches!(pos.as_str(), "relative" | "absolute" | "fixed" | "sticky");
    let z_raw = read_prop(tc, "z-index");
    let parsed_z = z_raw.parse::<i32>().ok();
    let has_z_index = parsed_z.is_some();
    let z = parsed_z.unwrap_or(0);
    let opacity_sc = read_prop(tc, "opacity")
        .parse::<f64>()
        .is_ok_and(|o| o.is_finite() && o < 1.0);
    let transform = read_prop(tc, "transform");
    let transform_sc = !transform.is_empty() && transform != "none";
    let creates_stacking_context = (is_positioned && has_z_index)
        || matches!(pos.as_str(), "fixed" | "sticky")
        || opacity_sc
        || transform_sc;

    let stack_bucket = if is_positioned {
        if z < 0 {
            -1
        } else if z > 0 {
            2
        } else {
            1
        }
    } else if creates_stacking_context {
        1
    } else {
        0
    };
    HitStyleInfo {
        skip: false,
        is_positioned,
        creates_stacking_context,
        stack_bucket,
        z_index: if is_positioned { z } else { 0 },
    }
}

fn cached_hit_style(
    scope: &mut v8::PinScope,
    raw: u32,
    cache: &mut HashMap<u32, HitStyleInfo>,
) -> HitStyleInfo {
    if let Some(&info) = cache.get(&raw) {
        return info;
    }
    let info = wrap_node(scope, raw)
        .map(|obj| read_hit_style_info(scope, obj))
        .unwrap_or(HitStyleInfo {
            skip: false,
            is_positioned: false,
            creates_stacking_context: false,
            stack_bucket: 0,
            z_index: 0,
        });
    cache.insert(raw, info);
    info
}

fn compute_paint_key(
    scope: &mut v8::PinScope,
    chain: &[(u32, usize)],
    style_cache: &mut HashMap<u32, HitStyleInfo>,
) -> PaintKey {
    let mut key = Vec::with_capacity(4);
    let Some(&(self_raw, self_order)) = chain.last() else {
        return key;
    };
    let mut auto_pos_ancestor: Option<usize> = None;
    for &(anc_raw, anc_order) in &chain[..chain.len() - 1] {
        let info = cached_hit_style(scope, anc_raw, style_cache);
        if info.creates_stacking_context {
            key.push((info.stack_bucket, info.z_index, anc_order));
            auto_pos_ancestor = None;
        } else if info.is_positioned {
            auto_pos_ancestor = Some(anc_order);
        }
    }
    let self_info = cached_hit_style(scope, self_raw, style_cache);
    if !self_info.is_positioned
        && !self_info.creates_stacking_context
        && let Some(pos_order) = auto_pos_ancestor
    {
        key.push((1, 0, pos_order));
    }
    key.push((self_info.stack_bucket, self_info.z_index, self_order));
    key
}

/// Real layout-backed CSS 2.1 stacking-context hit-test returning all elements
/// at viewport coordinates `(x, y)` in front-to-back paint order (ending in
/// `documentElement` when hit-testable, per CSSOM View §7).
pub(crate) fn hit_test_elements_at_point_in_doc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    doc_raw: u32,
    x: f64,
    y: f64,
) -> Vec<v8::Local<'s, v8::Object>> {
    let is_main_doc = doc_raw == NodeId::DOCUMENT.to_raw();
    let (sx, sy) = if is_main_doc {
        get_scroll_xy(scope)
    } else {
        (0.0, 0.0)
    };

    // Ensure layout is up-to-date first (releases mutable OpState borrow before immutable read).
    let _ = with_computed_layout_for_node(scope, doc_raw, |_| ());

    let (raw_hits, order_map, parent_map, doc_el_raw) = with_dom_state(scope, |ds| {
        let dom = &ds.dom;
        let eng = &ds.layout_engine;
        let root_nid = NodeId::from_raw(doc_raw);
        let doc_el = dom
            .child_elements(root_nid)
            .into_iter()
            .next()
            .map(NodeId::to_raw);
        let mut hits: Vec<(usize, u32)> = Vec::new();
        let mut orders: HashMap<u32, usize> = HashMap::new();
        let mut parents: HashMap<u32, u32> = HashMap::new();
        let mut stack: Vec<NodeId> = vec![root_nid];
        let mut order = 0usize;
        while let Some(nid) = stack.pop() {
            order += 1;
            if order > 50_000 {
                break;
            }
            let Some(node) = dom.get(nid) else { continue };
            if let Some(el) = node.as_element() {
                if is_skipped_tag(&el.name.local)
                    || el.name.local.eq_ignore_ascii_case("head")
                    || has_hidden_or_display_none(el)
                {
                    continue;
                }
                let raw = nid.to_raw();
                orders.insert(raw, order);
                if let Some(p) = node.parent
                    && dom.get(p).is_some_and(|pn| pn.is_element())
                {
                    parents.insert(raw, p.to_raw());
                }
                if eng.has_layout_node(nid) {
                    let rect = eng.computed_bounding_rect(nid);
                    let fixed = eng.is_in_fixed_subtree(nid);
                    let vx = if fixed { rect.x } else { rect.x - sx };
                    let vy = if fixed { rect.y } else { rect.y - sy };
                    if rect.width > 0.0
                        && rect.height > 0.0
                        && x >= vx
                        && x <= vx + rect.width
                        && y >= vy
                        && y <= vy + rect.height
                    {
                        hits.push((order, raw));
                    }
                }
            }
            let mut child = node.last_child;
            while let Some(cid) = child {
                stack.push(cid);
                child = dom.get(cid).and_then(|c| c.prev_sibling);
            }
        }
        (hits, orders, parents, doc_el)
    })
    .unwrap_or_default();

    let mut style_cache: HashMap<u32, HitStyleInfo> = HashMap::new();
    let mut ranked: Vec<(PaintKey, u32, v8::Local<'s, v8::Object>)> =
        Vec::with_capacity(raw_hits.len());

    for (order, raw) in raw_hits {
        let Some(obj) = wrap_node(scope, raw) else {
            continue;
        };
        let info = cached_hit_style(scope, raw, &mut style_cache);
        if info.skip {
            continue;
        }
        let mut chain = vec![(raw, order)];
        let mut cur = raw;
        for _ in 0..256 {
            let Some(&p) = parent_map.get(&cur) else {
                break;
            };
            let p_ord = order_map.get(&p).copied().unwrap_or(0);
            chain.push((p, p_ord));
            cur = p;
        }
        chain.reverse();
        let key = compute_paint_key(scope, &chain, &mut style_cache);
        ranked.push((key, raw, obj));
    }

    ranked.sort_by(|a, b| b.0.cmp(&a.0));

    let mut out: Vec<v8::Local<'s, v8::Object>> = Vec::with_capacity(ranked.len() + 1);
    let mut has_doc_el = false;
    for (_, raw, obj) in ranked {
        if doc_el_raw == Some(raw) {
            has_doc_el = true;
        }
        out.push(obj);
    }

    if !has_doc_el
        && let Some(root_raw) = doc_el_raw
        && !cached_hit_style(scope, root_raw, &mut style_cache).skip
        && let Some(root_obj) = wrap_node(scope, root_raw)
    {
        out.push(root_obj);
    }
    out
}

/// Real layout-backed CSS 2.1 stacking-context hit-test returning the topmost
/// element at viewport coordinates `(x, y)` (for CDP mouse/wheel dispatch).
pub(crate) fn hit_test_element_at_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(top) = hit_test_elements_at_point_in_doc(scope, NodeId::DOCUMENT.to_raw(), x, y)
        .into_iter()
        .next()
    {
        return Some(top);
    }
    let fallback_raw = with_dom(scope, |dom| {
        dom.get_elements_by_tag_name(NodeId::DOCUMENT, "body")
            .into_iter()
            .next()
            .or_else(|| dom.child_elements(NodeId::DOCUMENT).into_iter().next())
            .map(NodeId::to_raw)
    })
    .flatten()?;
    wrap_node(scope, fallback_raw)
}
