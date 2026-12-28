//! Native V8 W3C `SVGElement` interface (Wave 3B, `[Exposed=Window]`).
//!
//! Inherits `Element`, provides `ownerSVGElement`, `viewportElement`,
//! `SVGAnimatedString`-compatible `className`, `[SameObject]` `dataset` and
//! `style`, `getBBox()` returning native `DOMRect`, and `SVGTextContentElement`
//! metrics (`getComputedTextLength`, `getSubStringLength`, `getNumberOfChars`,
//! `getExtentOfChar`), retiring `spa_dom_extras_bootstrap.js`.

use super::arena_ops::{child_element_ids, get_attr, with_dom};
use super::html_element::{
    blur_element_common, computed_bounding_rect, focus_element_common, get_or_create_inline_style,
    set_inline_style_val, set_reflected_attr,
};
use super::wrapper::{try_node_id, wrap_node};
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::geometry::new_dom_rect;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_SVG_CLASSNAME: &str = "__bo_svg_classname__";

fn require_svg_id(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> Option<u32> {
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::SvgElement) {
        throw_type_error(scope, "Illegal invocation");
        return None;
    }
    try_node_id(scope, this.into())
}

// ---------------------------------------------------------------------------
// SVG Geometry & Text Metrics (pure Rust over `Dom`)
// ---------------------------------------------------------------------------

fn parse_num_attr(dom: &Dom, id: u32, name: &str, fallback: f64) -> f64 {
    let Some(raw) = get_attr(dom, id, name) else {
        return fallback;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return fallback;
    }
    // Parse leading finite float (handles units like "20px").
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

fn parse_coord_list_bbox(raw: &str) -> Option<(f64, f64, f64, f64)> {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut nums = Vec::new();
    let mut i = 0usize;
    while i < len {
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
    if nums.len() < 2 {
        return None;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut pair = 0usize;
    while pair + 1 < nums.len() {
        let x = nums[pair];
        let y = nums[pair + 1];
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
        pair += 2;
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

// ---------------------------------------------------------------------------
// SVGAnimatedString helper for `SVGElement.className` (GC-collectable)
// ---------------------------------------------------------------------------

fn svg_cn_get_val<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.data()) else {
        return;
    };
    let val = with_dom(scope, |dom| get_attr(dom, id, "class"))
        .flatten()
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn svg_cn_set_val<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(el) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(id) = try_node_id(scope, el.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_reflected_attr(scope, el, id, "class", val);
}

fn get_or_create_svg_class_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_private(scope, el, PRIV_SVG_CLASSNAME) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let obj = v8::Object::new(scope);
    let data: v8::Local<v8::Value> = el.into();
    let get_fn = v8::Function::builder(svg_cn_get_val)
        .length(0)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    let set_fn = v8::Function::builder(svg_cn_set_val)
        .length(1)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    if let Some(k) = v8_str(scope, "baseVal") {
        let mut d = v8::PropertyDescriptor::new_from_get_set(get_fn.into(), set_fn.into());
        d.set_enumerable(true);
        d.set_configurable(true);
        let _ = obj.define_property(scope, k.into(), &d);
    }
    if let Some(k) = v8_str(scope, "animVal") {
        let mut d =
            v8::PropertyDescriptor::new_from_get_set(get_fn.into(), v8::undefined(scope).into());
        d.set_enumerable(true);
        d.set_configurable(true);
        let _ = obj.define_property(scope, k.into(), &d);
    }
    if let Some(k) = v8_str(scope, "toString") {
        let _ = obj.set(scope, k.into(), get_fn.into());
    }
    if let Some(tag) = v8_str(scope, "SVGAnimatedString") {
        let sym = v8::Symbol::get_to_string_tag(scope);
        let _ = obj.define_own_property(
            scope,
            sym.into(),
            tag.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    set_private(scope, el, PRIV_SVG_CLASSNAME, obj.into());
    Some(obj)
}

// ---------------------------------------------------------------------------
// SVGElement callbacks
// ---------------------------------------------------------------------------

fn svg_get_owner_svg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_id(scope, args.this()) else {
        return;
    };
    let found = with_dom(scope, |dom| {
        let mut cur = dom.get(NodeId::from_raw(id)).and_then(|n| n.parent);
        for _ in 0..256 {
            let Some(nid) = cur else { break };
            if let Some(el) = dom.get(nid).and_then(|n| n.as_element()) {
                if el.name.local.eq_ignore_ascii_case("svg") {
                    return Some(nid.to_raw());
                }
            }
            cur = dom.get(nid).and_then(|n| n.parent);
        }
        None
    })
    .flatten();
    match found.and_then(|fid| wrap_node(scope, fid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn svg_get_viewport<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_id(scope, args.this()) else {
        return;
    };
    let found = with_dom(scope, |dom| {
        let mut cur = dom.get(NodeId::from_raw(id)).and_then(|n| n.parent);
        for _ in 0..256 {
            let Some(nid) = cur else { break };
            if let Some(el) = dom.get(nid).and_then(|n| n.as_element()) {
                let t = el.name.local.to_ascii_lowercase();
                if matches!(t.as_str(), "svg" | "symbol" | "image" | "foreignobject") {
                    return Some(nid.to_raw());
                }
            }
            cur = dom.get(nid).and_then(|n| n.parent);
        }
        None
    })
    .flatten();
    match found.and_then(|fid| wrap_node(scope, fid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn svg_get_class_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_svg_id(scope, this).is_none() {
        return;
    }
    if let Some(obj) = get_or_create_svg_class_name(scope, this) {
        rv.set(obj.into());
    }
}

fn svg_get_dataset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_svg_id(scope, this).is_none() {
        return;
    }
    if let Some(ds) = super::dataset::get_or_create_dataset(scope, this) {
        rv.set(ds.into());
    }
}

fn svg_get_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_id(scope, this) else {
        return;
    };
    if let Some(st) = get_or_create_inline_style(scope, this, id) {
        rv.set(st.into());
    }
}

fn svg_set_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_id(scope, this) else {
        return;
    };
    set_inline_style_val(scope, this, id, args.get(0));
}

fn svg_get_tab_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_id(scope, args.this()) else {
        return;
    };
    let n = with_dom(scope, |dom| {
        get_attr(dom, id, "tabindex")
            .and_then(|raw| raw.trim().parse::<i32>().ok())
            .unwrap_or(-1)
    })
    .unwrap_or(-1);
    rv.set_int32(n);
}

fn svg_set_tab_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_id(scope, this) else {
        return;
    };
    let Some(n) = args.get(0).int32_value(scope) else {
        return;
    };
    set_reflected_attr(scope, this, id, "tabindex", n.to_string());
}

fn svg_get_nonce<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_id(scope, args.this()) else {
        return;
    };
    let val = with_dom(scope, |dom| get_attr(dom, id, "nonce"))
        .flatten()
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn svg_set_nonce<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_id(scope, this) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_reflected_attr(scope, this, id, "nonce", val);
}

fn svg_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_id(scope, this) else {
        return;
    };
    focus_element_common(scope, this, id);
}

fn svg_blur<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_id(scope, this) else {
        return;
    };
    blur_element_common(scope, this, id);
}

fn svg_get_bbox<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_id(scope, args.this()) else {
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

fn svg_get_computed_text_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_id(scope, args.this()) else {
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

fn svg_get_sub_string_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_id(scope, args.this()) else {
        return;
    };
    let start_i = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(v) = args.get(0).int32_value(scope) else {
            return;
        };
        v
    } else {
        0
    };
    let count_i = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(v) = args.get(1).int32_value(scope) else {
            return;
        };
        v
    } else {
        0
    };
    let (u16s, fs) = with_dom(scope, |dom| {
        let txt = dom.text_content(NodeId::from_raw(id));
        (
            txt.encode_utf16().collect::<Vec<u16>>(),
            svg_font_size(dom, id),
        )
    })
    .unwrap_or_else(|| (Vec::new(), 16.0));
    let start = start_i.max(0) as usize;
    let count = count_i.max(0) as usize;
    if start > u16s.len() {
        throw_dom_exception(scope, "Index out of range.", "IndexSizeError");
        return;
    }
    let end = start.saturating_add(count).min(u16s.len());
    rv.set_double(measure_svg_utf16(&u16s[start..end], fs));
}

fn svg_get_number_of_chars<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_id(scope, args.this()) else {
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

fn svg_get_extent_of_char<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_id(scope, args.this()) else {
        return;
    };
    let idx_i = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(v) = args.get(0).int32_value(scope) else {
            return;
        };
        v
    } else {
        0
    };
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
    if idx_i < 0 || (idx_i as usize) >= u16s.len() {
        throw_dom_exception(scope, "Index out of range.", "IndexSizeError");
        return;
    }
    let idx = idx_i as usize;
    let x = base_x + measure_svg_utf16(&u16s[..idx], fs);
    let w = measure_svg_utf16(&u16s[idx..idx + 1], fs);
    let y = base_y - (fs * 0.88 * 1000.0).round() / 1000.0;
    let h = (fs * 1.18 * 1000.0).round() / 1000.0;
    if let Some(rect) = new_dom_rect(scope, x, y, w, h) {
        rv.set(rect.into());
    }
}

/// Install native `SVGElement` (`Element` subclass).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SvgElement)
        .inherit(InterfaceId::Element)
        .getter("ownerSVGElement", svg_get_owner_svg)
        .getter("viewportElement", svg_get_viewport)
        .getter("className", svg_get_class_name)
        .getter("dataset", svg_get_dataset)
        .getter_setter("style", svg_get_style, svg_set_style)
        .getter_setter("tabIndex", svg_get_tab_index, svg_set_tab_index)
        .getter_setter("nonce", svg_get_nonce, svg_set_nonce)
        .method("focus", svg_focus, 0)
        .method("blur", svg_blur, 0)
        .method("getBBox", svg_get_bbox, 0)
        .method("getComputedTextLength", svg_get_computed_text_length, 0)
        .method("getSubStringLength", svg_get_sub_string_length, 2)
        .method("getNumberOfChars", svg_get_number_of_chars, 0)
        .method("getExtentOfChar", svg_get_extent_of_char, 1)
        .finish();
}
