//! Native V8 core graphical, geometry, and text-content SVG interfaces
//! (`SVGGraphicsElement` `355`, `SVGGeometryElement` `356`,
//! `SVGTextContentElement` `373`, `SVGTextPositioningElement` `375`).

use std::f64::consts::PI;

use deno_core::v8;

use super::super::arena_ops::{child_element_ids, get_attr, with_dom};
use super::super::html_element::computed_bounding_rect;
use super::super::svg_element::require_svg_iface_id;
use super::super::wrapper::wrap_node;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{throw_dom_exception, throw_type_error, InterfaceBuilder};
use crate::js_runtime::webidl::geometry::{new_dom_matrix, new_dom_point, new_dom_rect, Matrix4};
use crate::js_runtime::webidl::store::InterfaceId;

// ---------------------------------------------------------------------------
// Pure-Rust SVG Geometry & Text Measurement Helpers
// ---------------------------------------------------------------------------

fn parse_num_attr(dom: &Dom, id: u32, name: &str, fallback: f64) -> f64 {
    let Some(raw) = get_attr(dom, id, name) else {
        return fallback;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return fallback;
    }
    let num_end = trimmed
        .find(|c: char| !matches!(c, '0'..='9' | '.' | '+' | '-' | 'e' | 'E'))
        .unwrap_or(trimmed.len());
    trimmed[..num_end]
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(fallback)
}

fn svg_font_size(dom: &Dom, start_id: u32) -> f64 {
    let mut cur = Some(NodeId::from_raw(start_id));
    for _ in 0..6 {
        let Some(nid) = cur else { break };
        let raw_id = nid.to_raw();
        if let Some(st) = get_attr(dom, raw_id, "style") {
            for part in st.split(';') {
                if let Some(colon) = part.find(':') {
                    if part[..colon].trim().eq_ignore_ascii_case("font-size") {
                        let rhs = part[colon + 1..].trim();
                        let end = rhs
                            .find(|c: char| !matches!(c, '0'..='9' | '.'))
                            .unwrap_or(rhs.len());
                        if let Ok(v) = rhs[..end].parse::<f64>() {
                            if v > 0.0 && v.is_finite() {
                                return v;
                            }
                        }
                    }
                }
            }
        }
        let attr_v = parse_num_attr(dom, raw_id, "font-size", 0.0);
        if attr_v > 0.0 {
            return attr_v;
        }
        cur = dom.get(nid).and_then(|n| n.parent);
    }
    16.0
}

fn measure_svg_utf16(units_slice: &[u16], font_size: f64) -> f64 {
    let mut units = 0.0_f64;
    for &c in units_slice {
        if matches!(c, 32 | 105 | 108 | 46 | 44 | 33 | 124) {
            units += 0.28;
        } else if matches!(c, 109 | 119 | 77 | 87) {
            units += 0.84;
        } else if c > 0x2e7f {
            units += 1.0;
        } else if (65..=90).contains(&c) {
            units += 0.68;
        } else {
            units += 0.56;
        }
    }
    (units * font_size * 1000.0).round() / 1000.0
}

fn parse_coord_pairs(raw: &str) -> Vec<(f64, f64)> {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut nums = Vec::new();
    let mut i = 0usize;
    while i < len && nums.len() < 16_384 {
        let b = bytes[i];
        let starts_num = b.is_ascii_digit()
            || (b == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit())
            || (b == b'-'
                && i + 1 < len
                && (bytes[i + 1].is_ascii_digit() || bytes[i + 1] == b'.'));
        if !starts_num {
            i += 1;
            continue;
        }
        let start = i;
        if b == b'-' {
            i += 1;
        }
        let mut seen_dot = false;
        while i < len {
            let c = bytes[i];
            if c.is_ascii_digit() {
                i += 1;
            } else if c == b'.' && !seen_dot {
                seen_dot = true;
                i += 1;
            } else {
                break;
            }
        }
        if let Ok(v) = raw[start..i].parse::<f64>() {
            if v.is_finite() {
                nums.push(v);
            }
        }
    }
    let mut out = Vec::with_capacity(nums.len() / 2);
    let mut idx = 0usize;
    while idx + 1 < nums.len() {
        out.push((nums[idx], nums[idx + 1]));
        idx += 2;
    }
    out
}

fn parse_coord_list_bbox(raw: &str) -> Option<(f64, f64, f64, f64)> {
    let pairs = parse_coord_pairs(raw);
    if pairs.is_empty() {
        return None;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (x, y) in pairs {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    if !min_x.is_finite() {
        return None;
    }
    Some((
        min_x,
        min_y,
        (max_x - min_x).max(0.0),
        (max_y - min_y).max(0.0),
    ))
}

fn compute_svg_bbox_dom(dom: &Dom, id: u32, depth: usize) -> Option<(f64, f64, f64, f64)> {
    if depth > 64 {
        return None;
    }
    let tag = dom
        .get(NodeId::from_raw(id))
        .and_then(|n| n.as_element())
        .map(|e| e.name.local.to_ascii_lowercase())
        .unwrap_or_default();

    match tag.as_str() {
        "text" | "tspan" | "textpath" => {
            let txt = dom.text_content(NodeId::from_raw(id));
            let u16s: Vec<u16> = txt.encode_utf16().collect();
            let fs = svg_font_size(dom, id);
            let w = measure_svg_utf16(&u16s, fs);
            let h = if u16s.is_empty() {
                0.0
            } else {
                (fs * 1.18 * 1000.0).round() / 1000.0
            };
            let x = parse_num_attr(dom, id, "x", 0.0);
            let y = parse_num_attr(dom, id, "y", 0.0) - (fs * 0.88 * 1000.0).round() / 1000.0;
            return Some((x, y, w, h));
        }
        "rect" | "image" | "foreignobject" => {
            return Some((
                parse_num_attr(dom, id, "x", 0.0),
                parse_num_attr(dom, id, "y", 0.0),
                parse_num_attr(dom, id, "width", 0.0),
                parse_num_attr(dom, id, "height", 0.0),
            ));
        }
        "circle" => {
            let cx = parse_num_attr(dom, id, "cx", 0.0);
            let cy = parse_num_attr(dom, id, "cy", 0.0);
            let r = parse_num_attr(dom, id, "r", 0.0);
            return Some((cx - r, cy - r, r * 2.0, r * 2.0));
        }
        "ellipse" => {
            let cx = parse_num_attr(dom, id, "cx", 0.0);
            let cy = parse_num_attr(dom, id, "cy", 0.0);
            let rx = parse_num_attr(dom, id, "rx", 0.0);
            let ry = parse_num_attr(dom, id, "ry", 0.0);
            return Some((cx - rx, cy - ry, rx * 2.0, ry * 2.0));
        }
        "line" => {
            let x1 = parse_num_attr(dom, id, "x1", 0.0);
            let y1 = parse_num_attr(dom, id, "y1", 0.0);
            let x2 = parse_num_attr(dom, id, "x2", 0.0);
            let y2 = parse_num_attr(dom, id, "y2", 0.0);
            return Some((x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs()));
        }
        "path" | "polygon" | "polyline" => {
            let attr = if tag == "path" { "d" } else { "points" };
            if let Some(raw) = get_attr(dom, id, attr) {
                if let Some(b) = parse_coord_list_bbox(&raw) {
                    if b.2 > 0.0 || b.3 > 0.0 {
                        return Some(b);
                    }
                }
            }
        }
        _ => {}
    }

    let kids = child_element_ids(dom, id);
    if !kids.is_empty() {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for cid in kids {
            if let Some((bx, by, bw, bh)) = compute_svg_bbox_dom(dom, cid, depth + 1) {
                if bw > 0.0 || bh > 0.0 {
                    min_x = min_x.min(bx);
                    min_y = min_y.min(by);
                    max_x = max_x.max(bx + bw);
                    max_y = max_y.max(by + bh);
                }
            }
        }
        if min_x.is_finite() {
            return Some((min_x, min_y, max_x - min_x, max_y - min_y));
        }
    }

    if tag == "svg" {
        if let Some(vb) = get_attr(dom, id, "viewBox") {
            let nums: Vec<f64> = vb
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<f64>().ok().filter(|v| v.is_finite()))
                .collect();
            if nums.len() == 4 {
                return Some((nums[0], nums[1], nums[2], nums[3]));
            }
        }
        return Some((
            0.0,
            0.0,
            parse_num_attr(dom, id, "width", 300.0),
            parse_num_attr(dom, id, "height", 150.0),
        ));
    }
    None
}

fn compute_svg_total_length(dom: &Dom, id: u32) -> f64 {
    let tag = dom
        .get(NodeId::from_raw(id))
        .and_then(|n| n.as_element())
        .map(|e| e.name.local.to_ascii_lowercase())
        .unwrap_or_default();
    match tag.as_str() {
        "circle" => 2.0 * PI * parse_num_attr(dom, id, "r", 0.0).max(0.0),
        "ellipse" => {
            let rx = parse_num_attr(dom, id, "rx", 0.0).max(0.0);
            let ry = parse_num_attr(dom, id, "ry", 0.0).max(0.0);
            if rx == 0.0 && ry == 0.0 {
                0.0
            } else {
                // Ramanujan perimeter approximation.
                let h = ((rx - ry) / (rx + ry)).powi(2);
                PI * (rx + ry) * (1.0 + (3.0 * h) / (10.0 + (4.0 - 3.0 * h).sqrt()))
            }
        }
        "rect" => {
            let w = parse_num_attr(dom, id, "width", 0.0).max(0.0);
            let h = parse_num_attr(dom, id, "height", 0.0).max(0.0);
            2.0 * (w + h)
        }
        "line" => {
            let dx = parse_num_attr(dom, id, "x2", 0.0) - parse_num_attr(dom, id, "x1", 0.0);
            let dy = parse_num_attr(dom, id, "y2", 0.0) - parse_num_attr(dom, id, "y1", 0.0);
            dx.hypot(dy)
        }
        "polygon" | "polyline" | "path" => {
            let attr = if tag == "path" { "d" } else { "points" };
            let Some(raw) = get_attr(dom, id, attr) else {
                return 0.0;
            };
            let pts = parse_coord_pairs(&raw);
            if pts.len() < 2 {
                return 0.0;
            }
            let mut sum = 0.0;
            for w in pts.windows(2) {
                sum += (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
            }
            if tag == "polygon" {
                let first = pts[0];
                let last = pts[pts.len() - 1];
                sum += (first.0 - last.0).hypot(first.1 - last.1);
            }
            sum
        }
        _ => 0.0,
    }
}

// ---------------------------------------------------------------------------
// `SVGGraphicsElement` (`355`) & `SVGGeometryElement` (`356`)
// ---------------------------------------------------------------------------

fn svgg_viewport_ancestor(dom: &Dom, id: u32, farthest: bool) -> Option<u32> {
    let mut cur = dom.get(NodeId::from_raw(id)).and_then(|n| n.parent);
    let mut found = None;
    for _ in 0..256 {
        let Some(nid) = cur else { break };
        if let Some(el) = dom.get(nid).and_then(|n| n.as_element()) {
            let t = el.name.local.to_ascii_lowercase();
            if matches!(t.as_str(), "svg" | "symbol" | "image" | "foreignobject") {
                found = Some(nid.to_raw());
                if !farthest {
                    break;
                }
            }
        }
        cur = dom.get(nid).and_then(|n| n.parent);
    }
    found
}

fn svgg_nearest_viewport<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgGraphicsElement) else {
        return;
    };
    let found = with_dom(scope, |dom| svgg_viewport_ancestor(dom, id, false)).flatten();
    match found.and_then(|fid| wrap_node(scope, fid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn svgg_farthest_viewport<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgGraphicsElement) else {
        return;
    };
    let found = with_dom(scope, |dom| svgg_viewport_ancestor(dom, id, true)).flatten();
    match found.and_then(|fid| wrap_node(scope, fid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn svgg_get_bbox<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgGraphicsElement) else {
        return;
    };
    let (x, y, w, h) = match with_dom(scope, |dom| compute_svg_bbox_dom(dom, id, 0)).flatten() {
        Some(rect) => rect,
        None => {
            let r = computed_bounding_rect(scope, id);
            (r.x, r.y, r.width, r.height)
        }
    };
    if let Some(dom_rect) = new_dom_rect(scope, x, y, w, h) {
        rv.set(dom_rect.into());
    }
}

fn svgg_get_ctm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_svg_iface_id(scope, args.this(), InterfaceId::SvgGraphicsElement).is_none() {
        return;
    }
    if let Some(mat) = new_dom_matrix(scope, Matrix4::identity()) {
        rv.set(mat.into());
    }
}

fn geom_get_total_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgGeometryElement) else {
        return;
    };
    let len = with_dom(scope, |dom| compute_svg_total_length(dom, id)).unwrap_or(0.0);
    rv.set_double(len);
}

fn geom_get_point_at_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgGeometryElement) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getPointAtLength' on 'SVGGeometryElement': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(dist) = args.get(0).number_value(scope) else {
        return;
    };
    let (x, y) = with_dom(scope, |dom| {
        if let Some((bx, by, bw, _)) = compute_svg_bbox_dom(dom, id, 0) {
            let total = compute_svg_total_length(dom, id);
            let frac = if total > 0.0 && dist.is_finite() {
                (dist / total).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (bx + bw * frac, by)
        } else {
            (0.0, 0.0)
        }
    })
    .unwrap_or((0.0, 0.0));
    if let Some(pt) = new_dom_point(scope, x, y, 0.0, 1.0) {
        rv.set(pt.into());
    }
}

fn geom_is_point_in<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_svg_iface_id(scope, args.this(), InterfaceId::SvgGeometryElement).is_none() {
        return;
    }
    rv.set_bool(false);
}

// ---------------------------------------------------------------------------
// `SVGTextContentElement` (`373`) & `SVGTextPositioningElement` (`375`)
// ---------------------------------------------------------------------------

fn txt_get_computed_len<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgTextContentElement)
    else {
        return;
    };
    let len = with_dom(scope, |dom| {
        let txt = dom.text_content(NodeId::from_raw(id));
        let u16s: Vec<u16> = txt.encode_utf16().collect();
        measure_svg_utf16(&u16s, svg_font_size(dom, id))
    })
    .unwrap_or(0.0);
    rv.set_double(len);
}

fn txt_get_sub_string_len<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgTextContentElement)
    else {
        return;
    };
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'getSubStringLength' on 'SVGTextContentElement': 2 arguments required.",
        );
        return;
    }
    let Some(start_u) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(count_u) = args.get(1).uint32_value(scope) else {
        return;
    };
    let (u16s, fs) = with_dom(scope, |dom| {
        let txt = dom.text_content(NodeId::from_raw(id));
        (
            txt.encode_utf16().collect::<Vec<u16>>(),
            svg_font_size(dom, id),
        )
    })
    .unwrap_or_else(|| (Vec::new(), 16.0));
    let start = start_u as usize;
    let count = count_u as usize;
    if start > u16s.len() {
        throw_dom_exception(scope, "Index out of range.", "IndexSizeError");
        return;
    }
    let end = start.saturating_add(count).min(u16s.len());
    rv.set_double(measure_svg_utf16(&u16s[start..end], fs));
}

fn txt_get_num_chars<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgTextContentElement)
    else {
        return;
    };
    let n = with_dom(scope, |dom| {
        dom.text_content(NodeId::from_raw(id))
            .encode_utf16()
            .count()
    })
    .unwrap_or(0);
    rv.set_uint32(n as u32);
}

fn txt_char_metrics(
    scope: &mut v8::PinScope,
    id: u32,
    args: &v8::FunctionCallbackArguments,
    method: &str,
) -> Option<(f64, f64, f64, f64)> {
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method}' on 'SVGTextContentElement': 1 argument required, but only 0 present."
            ),
        );
        return None;
    }
    let idx = args.get(0).uint32_value(scope)? as usize;
    let (u16s, fs, base_x, base_y) = with_dom(scope, |dom| {
        let txt = dom.text_content(NodeId::from_raw(id));
        (
            txt.encode_utf16().collect::<Vec<u16>>(),
            svg_font_size(dom, id),
            parse_num_attr(dom, id, "x", 0.0),
            parse_num_attr(dom, id, "y", 0.0),
        )
    })
    .unwrap_or_else(|| (Vec::new(), 16.0, 0.0, 0.0));
    if idx >= u16s.len() {
        throw_dom_exception(scope, "Index out of range.", "IndexSizeError");
        return None;
    }
    let x = base_x + measure_svg_utf16(&u16s[..idx], fs);
    let w = measure_svg_utf16(&u16s[idx..idx + 1], fs);
    let y = base_y - (fs * 0.88 * 1000.0).round() / 1000.0;
    let h = (fs * 1.18 * 1000.0).round() / 1000.0;
    Some((x, y, w, h))
}

fn txt_get_extent_of_char<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgTextContentElement)
    else {
        return;
    };
    let Some((x, y, w, h)) = txt_char_metrics(scope, id, &args, "getExtentOfChar") else {
        return;
    };
    if let Some(rect) = new_dom_rect(scope, x, y, w, h) {
        rv.set(rect.into());
    }
}

fn txt_get_start_pos<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgTextContentElement)
    else {
        return;
    };
    let Some((x, y, _, _)) = txt_char_metrics(scope, id, &args, "getStartPositionOfChar") else {
        return;
    };
    if let Some(pt) = new_dom_point(scope, x, y, 0.0, 1.0) {
        rv.set(pt.into());
    }
}

fn txt_get_end_pos<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgTextContentElement)
    else {
        return;
    };
    let Some((x, y, w, _)) = txt_char_metrics(scope, id, &args, "getEndPositionOfChar") else {
        return;
    };
    if let Some(pt) = new_dom_point(scope, x + w, y, 0.0, 1.0) {
        rv.set(pt.into());
    }
}

fn txt_get_rotation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgTextContentElement)
    else {
        return;
    };
    if txt_char_metrics(scope, id, &args, "getRotationOfChar").is_some() {
        rv.set_double(0.0);
    }
}

fn txt_char_num_at_pos<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_svg_iface_id(scope, args.this(), InterfaceId::SvgTextContentElement).is_none() {
        return;
    }
    rv.set_int32(-1);
}

fn txt_select_sub_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgTextContentElement)
    else {
        return;
    };
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'selectSubString' on 'SVGTextContentElement': 2 arguments required.",
        );
        return;
    }
    let Some(start_u) = args.get(0).uint32_value(scope) else {
        return;
    };
    if args.get(1).uint32_value(scope).is_none() {
        return;
    }
    let len = with_dom(scope, |dom| {
        dom.text_content(NodeId::from_raw(id))
            .encode_utf16()
            .count()
    })
    .unwrap_or(0);
    if (start_u as usize) > len {
        throw_dom_exception(scope, "Index out of range.", "IndexSizeError");
    }
}

/// Register `SVGGraphicsElement`, `SVGGeometryElement`, `SVGTextContentElement`,
/// and `SVGTextPositioningElement`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SvgGraphicsElement)
        .inherit(InterfaceId::SvgElement)
        .getter("nearestViewportElement", svgg_nearest_viewport)
        .getter("farthestViewportElement", svgg_farthest_viewport)
        .method("getBBox", svgg_get_bbox, 0)
        .method("getCTM", svgg_get_ctm, 0)
        .method("getScreenCTM", svgg_get_ctm, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SvgGeometryElement)
        .inherit(InterfaceId::SvgGraphicsElement)
        .method("getTotalLength", geom_get_total_length, 0)
        .method("getPointAtLength", geom_get_point_at_length, 1)
        .method("isPointInFill", geom_is_point_in, 0)
        .method("isPointInStroke", geom_is_point_in, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SvgTextContentElement)
        .inherit(InterfaceId::SvgGraphicsElement)
        .constant_u32("LENGTHADJUST_UNKNOWN", 0)
        .constant_u32("LENGTHADJUST_SPACING", 1)
        .constant_u32("LENGTHADJUST_SPACINGANDGLYPHS", 2)
        .method("getCharNumAtPosition", txt_char_num_at_pos, 0)
        .method("getComputedTextLength", txt_get_computed_len, 0)
        .method("getEndPositionOfChar", txt_get_end_pos, 1)
        .method("getExtentOfChar", txt_get_extent_of_char, 1)
        .method("getNumberOfChars", txt_get_num_chars, 0)
        .method("getRotationOfChar", txt_get_rotation, 1)
        .method("getStartPositionOfChar", txt_get_start_pos, 1)
        .method("getSubStringLength", txt_get_sub_string_len, 2)
        .method("selectSubString", txt_select_sub_string, 2)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SvgTextPositioningElement)
        .inherit(InterfaceId::SvgTextContentElement)
        .finish();
}
