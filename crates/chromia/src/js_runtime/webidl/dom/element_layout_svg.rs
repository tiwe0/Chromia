//! SVG element geometry & `viewBox` client-rect synthesis for
//! [`super::element_layout::compute_element_rect_and_offsets`].
//!
//! Zeroes non-rendered SVG containers (`<defs>`, `<symbol>`, `<clipPath>`,
//! `<mask>`, etc.) and invalid/negative geometry per SVG2, while projecting
//! rendered shapes (`<rect>`, `<circle>`, `<path>`, `<text>`, etc.) through
//! their owning `<svg>` viewport origin and `viewBox` scaling.

use deno_core::v8;

use super::arena_ops::{SVG_NS, get_attr, is_svg_tag, with_dom};
use super::element_layout::{ElementLayoutMetrics, with_computed_layout_for_node};
use super::svg_elements::graphics::compute_svg_bbox_dom;
use crate::dom::{Dom, NodeId};

fn is_non_rendered_svg_tag(tag_lower: &str) -> bool {
    matches!(
        tag_lower,
        "defs"
            | "symbol"
            | "clippath"
            | "mask"
            | "pattern"
            | "marker"
            | "filter"
            | "lineargradient"
            | "radialgradient"
            | "desc"
            | "metadata"
            | "title"
            | "style"
            | "script"
            | "animate"
            | "animatemotion"
            | "animatetransform"
            | "set"
    )
}

fn parse_svg_positive_attr(dom: &Dom, id: u32, name: &str) -> Option<f64> {
    let raw = get_attr(dom, id, name)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.ends_with('%') {
        return None;
    }
    let num_end = trimmed
        .find(|c: char| !matches!(c, '0'..='9' | '.' | '+' | '-' | 'e' | 'E'))
        .unwrap_or(trimmed.len());
    trimmed[..num_end]
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn parse_svg_viewbox(dom: &Dom, id: u32) -> Option<(f64, f64, f64, f64)> {
    let vb = get_attr(dom, id, "viewBox")?;
    let nums: Vec<f64> = vb
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f64>().ok().filter(|v| v.is_finite()))
        .collect();
    if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
        Some((nums[0], nums[1], nums[2], nums[3]))
    } else {
        None
    }
}

fn has_inline_style_prop(dom: &Dom, id: u32, prop: &str) -> bool {
    let Some(st) = get_attr(dom, id, "style") else {
        return false;
    };
    st.split(';').any(|decl| {
        decl.split_once(':')
            .is_some_and(|(k, v)| k.trim().eq_ignore_ascii_case(prop) && !v.trim().is_empty())
    })
}

enum SvgRectResolution {
    NotSvg,
    NonRendered,
    Geometry {
        owner_svg: Option<NodeId>,
        is_root_svg: bool,
        bx: f64,
        by: f64,
        bw: f64,
        bh: f64,
        view_box: Option<(f64, f64, f64, f64)>,
        preserve_none: bool,
        svg_attr_dims: (Option<f64>, Option<f64>),
        svg_css_dims: (bool, bool),
    },
}

/// Resolve SVG geometry metrics for a rendered (`has_layout_node`) DOM node,
/// returning `Some(metrics)` for SVG nodes (zeroed for non-rendered SVG
/// containers / negative dims) or `None` for non-SVG / explicitly CSS-sized
/// root `<svg>` elements.
pub(super) fn resolve_svg_layout_metrics(
    scope: &v8::PinScope,
    node_id: u32,
    base: ElementLayoutMetrics,
) -> Option<ElementLayoutMetrics> {
    let nid = NodeId::from_raw(node_id);
    let svg_res = with_dom(scope, |dom| {
        let Some(el) = dom.get(nid).and_then(|n| n.as_element()) else {
            return SvgRectResolution::NotSvg;
        };
        let tag_lower = el.name.local.to_ascii_lowercase();
        let is_svg = el.name.ns.as_deref() == Some(SVG_NS)
            || (el.name.ns.is_none() && is_svg_tag(&tag_lower));
        if !is_svg {
            return SvgRectResolution::NotSvg;
        }
        if is_non_rendered_svg_tag(&tag_lower) {
            return SvgRectResolution::NonRendered;
        }
        let is_root_svg = tag_lower == "svg";
        let mut owner_svg: Option<NodeId> = None;
        if !is_root_svg {
            let mut cur = dom.get(nid).and_then(|n| n.parent);
            for _ in 0..256 {
                let Some(p) = cur else { break };
                if let Some(pel) = dom.get(p).and_then(|n| n.as_element()) {
                    let pt = pel.name.local.to_ascii_lowercase();
                    if is_non_rendered_svg_tag(&pt) {
                        return SvgRectResolution::NonRendered;
                    }
                    if pt == "svg" {
                        owner_svg = Some(p);
                        break;
                    }
                }
                cur = dom.get(p).and_then(|n| n.parent);
            }
        }
        let svg_id_for_vb = owner_svg.unwrap_or(nid).to_raw();
        let svg_css_dims = (
            has_inline_style_prop(dom, svg_id_for_vb, "width"),
            has_inline_style_prop(dom, svg_id_for_vb, "height"),
        );
        if is_root_svg && svg_css_dims.0 && svg_css_dims.1 && base.width > 0.0 && base.height > 0.0
        {
            return SvgRectResolution::NotSvg;
        }
        let Some((bx, by, bw, bh)) = compute_svg_bbox_dom(dom, node_id, 0) else {
            return SvgRectResolution::NonRendered;
        };
        if !bx.is_finite()
            || !by.is_finite()
            || !bw.is_finite()
            || !bh.is_finite()
            || bw < 0.0
            || bh < 0.0
            || (bw == 0.0 && bh == 0.0)
        {
            return SvgRectResolution::NonRendered;
        }
        let view_box = (!is_root_svg)
            .then(|| parse_svg_viewbox(dom, svg_id_for_vb))
            .flatten();
        let preserve_none = (!is_root_svg)
            && get_attr(dom, svg_id_for_vb, "preserveAspectRatio")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"));
        let svg_attr_dims = (
            parse_svg_positive_attr(dom, svg_id_for_vb, "width"),
            parse_svg_positive_attr(dom, svg_id_for_vb, "height"),
        );
        SvgRectResolution::Geometry {
            owner_svg,
            is_root_svg,
            bx,
            by,
            bw,
            bh,
            view_box,
            preserve_none,
            svg_attr_dims,
            svg_css_dims,
        }
    })
    .unwrap_or(SvgRectResolution::NotSvg);

    let SvgRectResolution::Geometry {
        owner_svg,
        is_root_svg,
        bx,
        by,
        bw,
        bh,
        view_box,
        preserve_none,
        svg_attr_dims,
        svg_css_dims,
    } = svg_res
    else {
        return match svg_res {
            SvgRectResolution::NonRendered => Some(ElementLayoutMetrics::default()),
            _ => None,
        };
    };

    let (ox, oy, raw_ow, raw_oh) = if let Some(svg_nid) = owner_svg {
        with_computed_layout_for_node(scope, svg_nid.to_raw(), |eng| {
            let r = eng.computed_bounding_rect(svg_nid);
            (r.x, r.y, r.width, r.height)
        })
        .unwrap_or((base.x, base.y, 0.0, 0.0))
    } else {
        (base.x, base.y, base.width, base.height)
    };

    let resolved_svg_w = if svg_css_dims.0 && raw_ow > 0.0 {
        raw_ow
    } else {
        svg_attr_dims
            .0
            .unwrap_or(if raw_ow > 0.0 { raw_ow } else { 300.0 })
    };
    let resolved_svg_h = if svg_css_dims.1 && raw_oh > 0.0 {
        raw_oh
    } else {
        svg_attr_dims
            .1
            .unwrap_or(if raw_oh > 0.0 { raw_oh } else { 150.0 })
    };

    let (x, y, width, height) = if is_root_svg {
        (ox, oy, resolved_svg_w, resolved_svg_h)
    } else if let Some((vb_x, vb_y, vb_w, vb_h)) = view_box {
        let (ow, oh) = (resolved_svg_w, resolved_svg_h);
        if preserve_none {
            let sx = ow / vb_w;
            let sy = oh / vb_h;
            (
                ox + (bx - vb_x) * sx,
                oy + (by - vb_y) * sy,
                bw * sx,
                bh * sy,
            )
        } else {
            let scale = (ow / vb_w).min(oh / vb_h);
            let pad_x = (ow - vb_w * scale) * 0.5;
            let pad_y = (oh - vb_h * scale) * 0.5;
            (
                ox + pad_x + (bx - vb_x) * scale,
                oy + pad_y + (by - vb_y) * scale,
                bw * scale,
                bh * scale,
            )
        }
    } else {
        (ox + bx, oy + by, bw, bh)
    };

    Some(ElementLayoutMetrics {
        x,
        y,
        width,
        height,
        offset_width: width.round() as i32,
        offset_height: height.round() as i32,
        client_width: width.round() as i32,
        client_height: height.round() as i32,
    })
}
