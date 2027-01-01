//! Pure-Rust V8 locator resolution, strict visibility/layout measurement, and
//! DOM/CSSOM element inspection.
//!
//! Zero JS `eval`, zero `unsafe`, zero `#[allow(`, zero `v8::Global`, and zero
//! JS-visible global properties.

use std::collections::{BTreeMap, HashSet};

use deno_core::v8;

use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::dom_text::{MAX_DOM_WALK_STEPS, has_hidden_or_display_none, is_skipped_tag};
use crate::js_runtime::webidl::builder::{to_rust_string, v8_str};
use crate::js_runtime::webidl::dom::arena_ops::with_dom;
use crate::js_runtime::webidl::dom::wrapper::try_node_id;
use crate::page_locator::{
    BoundingBox, ElementInfo, LocatorError, LocatorQuery, ScrollIntoViewResult,
};
use crate::stealth::humanize::actions::{is_element_disabled, scroll_element_into_view_if_needed};

/// `tc_scope!`-guarded property read so throwing page getters never leave an
/// uncleared pending V8 exception in the caller's scope.
pub(crate) fn safe_get_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'_, v8::Object>,
    name: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let key = v8_str(scope, name)?;
    v8::tc_scope!(let tc, scope);
    obj.get(tc, key.into())
}

pub(crate) fn current_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Object>, LocatorError> {
    let global = scope.get_current_context().global(scope);
    safe_get_prop(scope, global, "document")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .ok_or_else(|| LocatorError::Engine("document unavailable".to_string()))
}

fn quantize_coord(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn safe_finite_num(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
) -> Option<f64> {
    safe_get_prop(scope, obj, name)
        .and_then(|v| v.number_value(scope))
        .filter(|v| v.is_finite())
}

/// Strictly read `el.getBoundingClientRect()` via V8, returning `None` if the
/// method is missing, throws, or returns non-finite coordinates, and quantizing
/// coordinates to 4 decimal places (no fabricated fallback dimensions).
pub(crate) fn try_read_quantized_bounding_rect(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> Option<(f64, f64, f64, f64)> {
    let fn_val = safe_get_prop(scope, el, "getBoundingClientRect")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    v8::tc_scope!(let tc, scope);
    let rect = fn_val
        .call(tc, el.into(), &[])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let x = safe_finite_num(tc, rect, "left")?;
    let y = safe_finite_num(tc, rect, "top")?;
    let w = safe_finite_num(tc, rect, "width")?;
    let h = safe_finite_num(tc, rect, "height")?;
    Some((
        quantize_coord(x),
        quantize_coord(y),
        quantize_coord(w),
        quantize_coord(h),
    ))
}

/// Query `root.querySelectorAll(selector)` via pure V8 (zero JS `eval`).
fn query_selector_all_on<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    root: v8::Local<'s, v8::Object>,
    selector: &str,
) -> Result<Vec<v8::Local<'s, v8::Object>>, LocatorError> {
    let qsa = safe_get_prop(scope, root, "querySelectorAll")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .ok_or_else(|| LocatorError::Engine("querySelectorAll unavailable".to_string()))?;
    let sel_v8 = v8_str(scope, selector)
        .ok_or_else(|| LocatorError::Engine("failed to allocate selector string".to_string()))?;

    v8::tc_scope!(let tc, scope);
    let Some(list_val) = qsa.call(tc, root.into(), &[sel_v8.into()]) else {
        let msg = tc
            .exception()
            .and_then(|e| to_rust_string(tc, e))
            .unwrap_or_else(|| format!("invalid CSS selector '{selector}'"));
        return Err(LocatorError::InvalidQuery(msg));
    };
    let Ok(list_obj) = v8::Local::<v8::Object>::try_from(list_val) else {
        return Ok(Vec::new());
    };
    let len = safe_get_prop(tc, list_obj, "length")
        .and_then(|v| v.uint32_value(tc))
        .unwrap_or(0);
    let mut out = Vec::with_capacity(len as usize);
    for idx in 0..len {
        if let Some(el) = list_obj
            .get_index(tc, idx)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        {
            out.push(el);
        }
    }
    Ok(out)
}

/// Resolve all matching elements for `query` in document order.
pub(crate) fn resolve_locator_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: &LocatorQuery,
) -> Result<Vec<v8::Local<'s, v8::Object>>, LocatorError> {
    query.validate()?;
    let doc = current_document(scope)?;
    let mut roots: Vec<v8::Local<'s, v8::Object>> = vec![doc];

    for step in &query.steps {
        let sel = step.selector.trim();
        let mut next: Vec<v8::Local<'s, v8::Object>> = Vec::new();
        let mut seen_ids: HashSet<u32> = HashSet::new();
        for root in roots {
            for el in query_selector_all_on(scope, root, sel)? {
                if let Some(nid) = try_node_id(scope, el.into()) {
                    if !seen_ids.insert(nid) {
                        continue;
                    }
                } else if next.iter().any(|e| e.strict_equals(el.into())) {
                    continue;
                }
                next.push(el);
            }
        }

        if step.visible_only {
            next.retain(|&el| is_element_visible(scope, el));
        }
        if let Some(ref needle) = step.has_text {
            next.retain(|&el| element_matches_text(scope, el, needle));
        }
        if let Some(nth) = step.nth {
            let len = next.len();
            next = if nth >= 0 {
                let idx = nth as usize;
                next.get(idx).copied().into_iter().collect()
            } else {
                let rev = nth.unsigned_abs() as usize;
                if rev <= len {
                    vec![next[len - rev]]
                } else {
                    Vec::new()
                }
            };
        }

        roots = next;
        if roots.is_empty() {
            break;
        }
    }

    Ok(roots)
}

/// Resolve a single element for `query`, enforcing `strict` mode when enabled.
pub(crate) fn resolve_locator_one<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: &LocatorQuery,
) -> Result<v8::Local<'s, v8::Object>, LocatorError> {
    let matches = resolve_locator_all(scope, query)?;
    if matches.is_empty() {
        return Err(LocatorError::NotFound(format!(
            "locator '{}' matched 0 elements",
            query.describe()
        )));
    }
    if query.strict && matches.len() > 1 {
        return Err(LocatorError::StrictModeViolation {
            count: matches.len(),
            selector: query.describe(),
        });
    }
    Ok(matches[0])
}

/// Resolve an optional single element for `query` (`Ok(None)` on 0 matches,
/// still enforcing `strict` mode when `> 1` matches).
pub(crate) fn resolve_locator_opt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: &LocatorQuery,
) -> Result<Option<v8::Local<'s, v8::Object>>, LocatorError> {
    let matches = resolve_locator_all(scope, query)?;
    if matches.is_empty() {
        return Ok(None);
    }
    if query.strict && matches.len() > 1 {
        return Err(LocatorError::StrictModeViolation {
            count: matches.len(),
            selector: query.describe(),
        });
    }
    Ok(Some(matches[0]))
}

pub(crate) fn is_element_connected(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    safe_get_prop(scope, el, "isConnected").is_some_and(|v| v.boolean_value(scope))
}

fn get_computed_style_prop(
    scope: &mut v8::PinScope,
    get_cs: v8::Local<v8::Function>,
    global: v8::Local<v8::Object>,
    el: v8::Local<v8::Object>,
    prop: &str,
) -> Option<String> {
    v8::tc_scope!(let tc, scope);
    let style_obj = get_cs
        .call(tc, global.into(), &[el.into()])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let gpv = safe_get_prop(tc, style_obj, "getPropertyValue")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let prop_v8 = v8_str(tc, prop)?;
    gpv.call(tc, style_obj.into(), &[prop_v8.into()])
        .and_then(|v| to_rust_string(tc, v))
}

fn has_hidden_attr(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    if let Some(nid) = try_node_id(scope, el.into()) {
        return with_dom(scope, |dom| {
            dom.get(NodeId::from_raw(nid))
                .and_then(|n| n.as_element())
                .is_some_and(|e| {
                    e.attrs
                        .iter()
                        .any(|a| a.name.local.eq_ignore_ascii_case("hidden"))
                })
        })
        .unwrap_or(false);
    }
    safe_get_prop(scope, el, "hidden").is_some_and(|v| v.boolean_value(scope))
}

fn is_hidden_by_closed_details(
    scope: &mut v8::PinScope,
    child: v8::Local<v8::Object>,
    parent: v8::Local<v8::Object>,
) -> bool {
    let parent_tag = safe_get_prop(scope, parent, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    if !parent_tag.eq_ignore_ascii_case("DETAILS") {
        return false;
    }
    let is_open = safe_get_prop(scope, parent, "open").is_some_and(|v| v.boolean_value(scope))
        || read_element_attribute(scope, parent, "open").is_some();
    if is_open {
        return false;
    }
    let mut cur = safe_get_prop(scope, parent, "firstElementChild")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    for _ in 0..10_000 {
        let Some(sib) = cur else { break };
        let sib_tag = safe_get_prop(scope, sib, "tagName")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        if sib_tag.eq_ignore_ascii_case("SUMMARY") {
            return !sib.strict_equals(child.into());
        }
        cur = safe_get_prop(scope, sib, "nextElementSibling")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    }
    true
}

/// Check computed display/hidden/details/visibility/opacity chain for `el` and
/// its ancestors (crossing `ShadowRoot.host` boundaries).
/// Returns `(box_or_visibility_hidden, opacity_zero)`.
fn check_style_visibility_chain(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> (bool, bool) {
    let global = scope.get_current_context().global(scope);
    let get_cs = safe_get_prop(scope, global, "getComputedStyle")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());

    let mut cur = Some(el);
    let mut is_self = true;
    let mut opacity_zero = false;

    for _ in 0..10_000 {
        let Some(node) = cur else { break };
        if has_hidden_attr(scope, node) {
            return (true, true);
        }
        if let Some(gcs) = get_cs {
            if let Some(disp) = get_computed_style_prop(scope, gcs, global, node, "display")
                && disp.trim().eq_ignore_ascii_case("none")
            {
                return (true, true);
            }
            if let Some(op) = get_computed_style_prop(scope, gcs, global, node, "opacity")
                && op.trim().parse::<f64>().is_ok_and(|v| v <= 0.0)
            {
                opacity_zero = true;
            }
            if is_self
                && let Some(vis) = get_computed_style_prop(scope, gcs, global, node, "visibility")
            {
                let v = vis.trim();
                if v.eq_ignore_ascii_case("hidden") || v.eq_ignore_ascii_case("collapse") {
                    return (true, true);
                }
            }
        }
        is_self = false;
        let next = safe_get_prop(scope, node, "parentElement")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .or_else(|| {
                let pn = safe_get_prop(scope, node, "parentNode")
                    .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
                safe_get_prop(scope, pn, "host")
                    .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            });
        if let Some(parent) = next
            && is_hidden_by_closed_details(scope, node, parent)
        {
            return (true, true);
        }
        cur = next;
    }
    (false, opacity_zero)
}

/// Returns `true` iff `el` is connected, not hidden by HTML `hidden` or CSS
/// (`display: none`, `visibility: hidden`/`collapse`, `opacity: 0` on self or
/// ancestors), and has a real positive bounding box (`width > 0 && height > 0`).
pub(crate) fn is_element_visible(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    if !is_element_connected(scope, el) {
        return false;
    }
    let (display_none, style_hidden) = check_style_visibility_chain(scope, el);
    if display_none || style_hidden {
        return false;
    }
    try_read_quantized_bounding_rect(scope, el).is_some_and(|(_, _, w, h)| w > 0.0 && h > 0.0)
}

/// Read quantized bounding box for `el` offset into top-level viewport coords,
/// returning `None` when detached, `display: none` / `hidden`, missing
/// `getBoundingClientRect`, or zero-sized.
pub(crate) fn read_element_bounding_box(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    offset: (f64, f64),
) -> Option<BoundingBox> {
    if !is_element_connected(scope, el) {
        return None;
    }
    let (display_none, _) = check_style_visibility_chain(scope, el);
    if display_none {
        return None;
    }
    let (x, y, width, height) = try_read_quantized_bounding_rect(scope, el)?;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(BoundingBox {
        x: quantize_coord(x + offset.0),
        y: quantize_coord(y + offset.1),
        width,
        height,
    })
}

/// Scroll `el` into the viewport if off-screen and return updated box metrics.
pub(crate) fn scroll_element_into_view(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    offset: (f64, f64),
) -> ScrollIntoViewResult {
    let (scrolled, _) = scroll_element_into_view_if_needed(scope, el);
    let bounding_box = read_element_bounding_box(scope, el, offset);
    ScrollIntoViewResult {
        scrolled,
        bounding_box,
    }
}

fn extract_subtree_visible_text(dom: &Dom, root: NodeId) -> String {
    let mut out = String::new();
    let mut stack: Vec<NodeId> = vec![root];
    let mut visited: HashSet<NodeId> = HashSet::with_capacity(32);
    let mut steps = 0usize;

    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        steps += 1;
        if steps > MAX_DOM_WALK_STEPS {
            break;
        }
        let Some(node) = dom.get(id) else { continue };
        match &node.data {
            NodeData::Text(t) => {
                let mut prev_ws = out.is_empty() || out.ends_with(' ');
                for ch in t.chars() {
                    if ch.is_whitespace() {
                        if !prev_ws {
                            out.push(' ');
                            prev_ws = true;
                        }
                    } else {
                        out.push(ch);
                        prev_ws = false;
                    }
                }
            }
            NodeData::Element(el) => {
                if id != root && (is_skipped_tag(&el.name.local) || has_hidden_or_display_none(el))
                {
                    continue;
                }
                if id == root && is_skipped_tag(&el.name.local) {
                    continue;
                }
                if el.name.local.eq_ignore_ascii_case("br") {
                    if !out.is_empty() && !out.ends_with(' ') {
                        out.push(' ');
                    }
                    continue;
                }
                if id != root
                    && matches!(
                        el.name.local.to_ascii_lowercase().as_str(),
                        "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                    )
                    && !out.is_empty()
                    && !out.ends_with(' ')
                {
                    out.push(' ');
                }
                if el.name.local.eq_ignore_ascii_case("details")
                    && !el
                        .attrs
                        .iter()
                        .any(|a| a.name.local.eq_ignore_ascii_case("open"))
                {
                    let mut child = node.first_child;
                    while let Some(c) = child {
                        if let Some(cn) = dom.get(c) {
                            if cn
                                .as_element()
                                .is_some_and(|e| e.name.local.eq_ignore_ascii_case("summary"))
                            {
                                stack.push(c);
                                break;
                            }
                            child = cn.next_sibling;
                        } else {
                            break;
                        }
                    }
                    continue;
                }
                let mut kids = Vec::new();
                let mut child = node.first_child;
                while let Some(c) = child {
                    kids.push(c);
                    child = dom.get(c).and_then(|n| n.next_sibling);
                }
                for c in kids.into_iter().rev() {
                    stack.push(c);
                }
            }
            NodeData::Document | NodeData::DocumentFragment | NodeData::ShadowRoot { .. } => {
                let mut kids = Vec::new();
                let mut child = node.first_child;
                while let Some(c) = child {
                    kids.push(c);
                    child = dom.get(c).and_then(|n| n.next_sibling);
                }
                for c in kids.into_iter().rev() {
                    stack.push(c);
                }
            }
            _ => {}
        }
    }
    out.trim().to_string()
}

pub(crate) fn extract_element_visible_text(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> String {
    if let Some(nid) = try_node_id(scope, el.into())
        && let Some(text) = with_dom(scope, |dom| {
            extract_subtree_visible_text(dom, NodeId::from_raw(nid))
        })
    {
        return text;
    }
    safe_get_prop(scope, el, "textContent")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn element_matches_text(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, needle: &str) -> bool {
    extract_element_visible_text(scope, el).contains(needle)
}

pub(crate) fn read_element_attribute(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    name: &str,
) -> Option<String> {
    let ga = safe_get_prop(scope, el, "getAttribute")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let name_v8 = v8_str(scope, name)?;
    v8::tc_scope!(let tc, scope);
    let val = ga.call(tc, el.into(), &[name_v8.into()])?;
    if val.is_null_or_undefined() {
        return None;
    }
    to_rust_string(tc, val)
}

fn collect_element_attributes(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> BTreeMap<String, String> {
    if let Some(nid) = try_node_id(scope, el.into())
        && let Some(map) = with_dom(scope, |dom| {
            let mut out = BTreeMap::new();
            if let Some(elem) = dom.get(NodeId::from_raw(nid)).and_then(|n| n.as_element()) {
                for attr in &elem.attrs {
                    out.insert(attr.name.qualified().into_owned(), attr.value.clone());
                }
            }
            out
        })
    {
        return map;
    }
    let mut out = BTreeMap::new();
    if let Some(attrs) = safe_get_prop(scope, el, "attributes")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        let len = safe_get_prop(scope, attrs, "length")
            .and_then(|v| v.uint32_value(scope))
            .unwrap_or(0);
        for i in 0..len {
            if let Some(a) = attrs
                .get_index(scope, i)
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                && let Some(k) =
                    safe_get_prop(scope, a, "name").and_then(|v| to_rust_string(scope, v))
            {
                let v = safe_get_prop(scope, a, "value")
                    .and_then(|val| to_rust_string(scope, val))
                    .unwrap_or_default();
                out.insert(k, v);
            }
        }
    }
    out
}

/// Inspect full DOM, CSSOM, form-control, and layout metadata of `el`.
pub(crate) fn inspect_element(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    offset: (f64, f64),
) -> ElementInfo {
    let tag_name = safe_get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let tag_upper = tag_name.to_ascii_uppercase();
    let text = extract_element_visible_text(scope, el);
    let raw_text = safe_get_prop(scope, el, "textContent")
        .filter(|v| !v.is_null_or_undefined())
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let html = safe_get_prop(scope, el, "innerHTML")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let outer_html = safe_get_prop(scope, el, "outerHTML")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let attributes = collect_element_attributes(scope, el);

    let value = if matches!(
        tag_upper.as_str(),
        "INPUT" | "TEXTAREA" | "SELECT" | "OPTION" | "BUTTON" | "OUTPUT" | "PROGRESS" | "METER"
    ) {
        safe_get_prop(scope, el, "value")
            .filter(|v| !v.is_null_or_undefined())
            .and_then(|v| to_rust_string(scope, v))
    } else {
        None
    };

    let checked = if tag_upper == "INPUT" {
        let ty = safe_get_prop(scope, el, "type")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        if ty.eq_ignore_ascii_case("checkbox") || ty.eq_ignore_ascii_case("radio") {
            Some(safe_get_prop(scope, el, "checked").is_some_and(|v| v.boolean_value(scope)))
        } else {
            None
        }
    } else {
        None
    };

    let attached = is_element_connected(scope, el);
    let (display_none, style_hidden) = if attached {
        check_style_visibility_chain(scope, el)
    } else {
        (true, true)
    };
    let rect_opt = if attached && !display_none {
        try_read_quantized_bounding_rect(scope, el).filter(|(_, _, w, h)| *w > 0.0 && *h > 0.0)
    } else {
        None
    };
    let bounding_box = rect_opt.map(|(x, y, width, height)| BoundingBox {
        x: quantize_coord(x + offset.0),
        y: quantize_coord(y + offset.1),
        width,
        height,
    });
    let visible = attached && !display_none && !style_hidden && bounding_box.is_some();
    let enabled = !is_element_disabled(scope, el);

    ElementInfo {
        tag_name,
        text,
        raw_text,
        html,
        outer_html,
        value,
        attributes,
        visible,
        attached,
        enabled,
        checked,
        bounding_box,
    }
}
