//! Pure-Rust V8 DOM querying, attribute reading, visibility checking, and
//! quantized bounding-box helpers for [`super::Page::extract`].
//!
//! Every V8 property read and method call runs inside a `v8::tc_scope!`
//! catching hostile throwing getters and propagating `V8ActionGuard` execution
//! termination immediately.

use std::collections::BTreeMap;

use deno_core::v8;
use serde_json::{Map, Value};

use super::ExtractError;
use super::text::extract_node_visible_text;
use crate::dom::node::NodeId;
use crate::js_runtime::webidl::builder::v8_str;
use crate::js_runtime::webidl::dom::arena_ops::with_dom;
use crate::js_runtime::webidl::dom::wrapper::try_node_id;

/// Maximum ancestor steps walked when evaluating inherited visibility constraints.
const MAX_ANCESTOR_STEPS: usize = 10_000;

pub(super) fn terminated_err() -> ExtractError {
    ExtractError::Engine("extract execution terminated".to_string())
}

pub(super) fn check_not_terminated(scope: &v8::PinScope<'_, '_>) -> Result<(), ExtractError> {
    if scope.is_execution_terminating() {
        return Err(terminated_err());
    }
    Ok(())
}

/// Read `obj[name]` inside a `v8::TryCatch` so throwing getters never leave a
/// pending exception in the outer scope, while propagating V8 termination.
pub(super) fn safe_get_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    name: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, ExtractError> {
    check_not_terminated(scope)?;
    let Some(key) = v8_str(scope, name) else {
        return Ok(None);
    };
    v8::tc_scope!(let tc, scope);
    let val = obj.get(tc, key.into());
    if tc.has_terminated() {
        return Err(terminated_err());
    }
    if tc.has_caught() {
        return Ok(None);
    }
    Ok(val)
}

/// Convert a V8 value to a Rust `String` inside a `v8::TryCatch` so hostile
/// `toString()` getters never leave pending exceptions.
pub(super) fn safe_to_rust_string(
    scope: &mut v8::PinScope<'_, '_>,
    val: v8::Local<'_, v8::Value>,
) -> Result<Option<String>, ExtractError> {
    check_not_terminated(scope)?;
    v8::tc_scope!(let tc, scope);
    let s = val.to_string(tc);
    if tc.has_terminated() {
        return Err(terminated_err());
    }
    if tc.has_caught() {
        return Ok(None);
    }
    Ok(s.map(|v| v.to_rust_string_lossy(tc)))
}

pub(super) fn read_opt_string_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    prop: &str,
) -> Result<Option<String>, ExtractError> {
    let Some(val) = safe_get_prop(scope, el, prop)? else {
        return Ok(None);
    };
    if val.is_null_or_undefined() {
        return Ok(None);
    }
    safe_to_rust_string(scope, val)
}

pub(super) fn query_first_on<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    root: v8::Local<'s, v8::Object>,
    selector: &str,
) -> Result<Option<v8::Local<'s, v8::Object>>, ExtractError> {
    let qs = safe_get_prop(scope, root, "querySelector")?
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .ok_or_else(|| ExtractError::Engine("querySelector unavailable on scope".to_string()))?;
    let sel_v8 = v8_str(scope, selector)
        .ok_or_else(|| ExtractError::Engine("failed to allocate V8 selector string".to_string()))?;

    v8::tc_scope!(let tc, scope);
    let Some(res) = qs.call(tc, root.into(), &[sel_v8.into()]) else {
        if tc.has_terminated() {
            return Err(terminated_err());
        }
        let msg = tc
            .exception()
            .and_then(|e| e.to_string(tc).map(|s| s.to_rust_string_lossy(tc)))
            .unwrap_or_else(|| format!("invalid selector '{selector}'"));
        return Err(ExtractError::InvalidSelector(msg));
    };
    if res.is_null_or_undefined() {
        return Ok(None);
    }
    Ok(v8::Local::<v8::Object>::try_from(res).ok())
}

pub(super) fn query_all_on<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    root: v8::Local<'s, v8::Object>,
    selector: &str,
) -> Result<Vec<v8::Local<'s, v8::Object>>, ExtractError> {
    let qsa = safe_get_prop(scope, root, "querySelectorAll")?
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .ok_or_else(|| ExtractError::Engine("querySelectorAll unavailable on scope".to_string()))?;
    let sel_v8 = v8_str(scope, selector)
        .ok_or_else(|| ExtractError::Engine("failed to allocate V8 selector string".to_string()))?;

    v8::tc_scope!(let tc, scope);
    let Some(res) = qsa.call(tc, root.into(), &[sel_v8.into()]) else {
        if tc.has_terminated() {
            return Err(terminated_err());
        }
        let msg = tc
            .exception()
            .and_then(|e| e.to_string(tc).map(|s| s.to_rust_string_lossy(tc)))
            .unwrap_or_else(|| format!("invalid selector '{selector}'"));
        return Err(ExtractError::InvalidSelector(msg));
    };
    let Ok(list) = v8::Local::<v8::Object>::try_from(res) else {
        return Ok(Vec::new());
    };
    let len = safe_get_prop(tc, list, "length")?
        .and_then(|v| v.uint32_value(tc))
        .unwrap_or(0);
    let mut items = Vec::with_capacity(len as usize);
    for i in 0..len {
        v8::tc_scope!(let idx_tc, tc);
        let item = list.get_index(idx_tc, i);
        if idx_tc.has_terminated() {
            return Err(terminated_err());
        }
        if let Some(val) = item
            && let Ok(obj) = v8::Local::<v8::Object>::try_from(val)
        {
            items.push(obj);
        }
    }
    Ok(items)
}

pub(super) fn read_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    name: &str,
) -> Result<Option<String>, ExtractError> {
    let Some(get_attr_fn) = safe_get_prop(scope, el, "getAttribute")?
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return Ok(None);
    };
    let Some(key) = v8_str(scope, name) else {
        return Ok(None);
    };
    v8::tc_scope!(let tc, scope);
    let Some(val) = get_attr_fn.call(tc, el.into(), &[key.into()]) else {
        if tc.has_terminated() {
            return Err(terminated_err());
        }
        return Ok(None);
    };
    if val.is_null_or_undefined() {
        return Ok(None);
    }
    safe_to_rust_string(tc, val)
}

pub(super) fn read_all_attributes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Result<Map<String, Value>, ExtractError> {
    if let Some(nid) = try_node_id(scope, el.into())
        && let Some(attrs) = with_dom(scope, |dom| {
            let mut sorted = BTreeMap::new();
            if let Some(node) = dom.get(NodeId::from_raw(nid))
                && let Some(elem) = node.as_element()
            {
                for attr in &elem.attrs {
                    sorted.insert(attr.name.qualified().into_owned(), attr.value.clone());
                }
            }
            sorted
        })
    {
        let mut map = Map::with_capacity(attrs.len());
        for (k, v) in attrs {
            map.insert(k, Value::String(v));
        }
        return Ok(map);
    }

    let mut map = Map::new();
    let Some(attrs_obj) = safe_get_prop(scope, el, "attributes")?
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return Ok(map);
    };
    let len = safe_get_prop(scope, attrs_obj, "length")?
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    for i in 0..len {
        v8::scope!(let attr_scope, scope);
        v8::tc_scope!(let tc, attr_scope);
        let item = attrs_obj.get_index(tc, i);
        if tc.has_terminated() {
            return Err(terminated_err());
        }
        if let Some(item_val) = item
            && let Ok(attr_obj) = v8::Local::<v8::Object>::try_from(item_val)
            && let Some(name) = read_opt_string_prop(tc, attr_obj, "name")?
        {
            let val = read_opt_string_prop(tc, attr_obj, "value")?.unwrap_or_default();
            map.insert(name, Value::String(val));
        }
    }
    Ok(map)
}

fn has_hidden_attr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Result<bool, ExtractError> {
    let Some(has_fn) = safe_get_prop(scope, el, "hasAttribute")?
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return Ok(false);
    };
    let Some(key) = v8_str(scope, "hidden") else {
        return Ok(false);
    };
    v8::tc_scope!(let tc, scope);
    let res = has_fn.call(tc, el.into(), &[key.into()]);
    if tc.has_terminated() {
        return Err(terminated_err());
    }
    Ok(res.is_some_and(|v| v.boolean_value(tc)))
}

fn get_computed_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Result<Option<v8::Local<'s, v8::Object>>, ExtractError> {
    let global = scope.get_current_context().global(scope);
    let Some(gcs) = safe_get_prop(scope, global, "getComputedStyle")?
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return Ok(None);
    };
    v8::tc_scope!(let tc, scope);
    let Some(res) = gcs.call(tc, global.into(), &[el.into()]) else {
        if tc.has_terminated() {
            return Err(terminated_err());
        }
        return Ok(None);
    };
    Ok(v8::Local::<v8::Object>::try_from(res).ok())
}

fn style_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    prop: &str,
) -> Result<Option<String>, ExtractError> {
    if let Some(gpv) = safe_get_prop(scope, style, "getPropertyValue")?
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        && let Some(k) = v8_str(scope, prop)
    {
        v8::tc_scope!(let tc, scope);
        let call_res = gpv.call(tc, style.into(), &[k.into()]);
        if tc.has_terminated() {
            return Err(terminated_err());
        }
        if let Some(val) = call_res
            && let Some(s) = safe_to_rust_string(tc, val)?
            && !s.is_empty()
        {
            return Ok(Some(s));
        }
    }
    read_opt_string_prop(scope, style, prop)
}

fn is_connected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Result<bool, ExtractError> {
    Ok(safe_get_prop(scope, el, "isConnected")?.is_some_and(|v| v.boolean_value(scope)))
}

/// Walk up to the next flat-tree element ancestor, crossing `ShadowRoot.host`
/// when `parentElement` is null at a shadow boundary.
fn parent_or_shadow_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Result<Option<v8::Local<'s, v8::Object>>, ExtractError> {
    if let Some(parent_el) = safe_get_prop(scope, el, "parentElement")?
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        return Ok(Some(parent_el));
    }
    if let Some(parent_node) = safe_get_prop(scope, el, "parentNode")?
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        && let Some(host) = safe_get_prop(scope, parent_node, "host")?
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        return Ok(Some(host));
    }
    Ok(None)
}

fn is_hidden_by_closed_details<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    child: v8::Local<'s, v8::Object>,
    parent: v8::Local<'s, v8::Object>,
) -> Result<bool, ExtractError> {
    let tag = read_opt_string_prop(scope, parent, "tagName")?.unwrap_or_default();
    if !tag.eq_ignore_ascii_case("DETAILS") {
        return Ok(false);
    }
    let is_open = safe_get_prop(scope, parent, "open")?.is_some_and(|v| v.boolean_value(scope))
        || read_attribute(scope, parent, "open")?.is_some();
    if is_open {
        return Ok(false);
    }
    let mut cur = safe_get_prop(scope, parent, "firstElementChild")?
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let mut steps = 0usize;
    while let Some(sib) = cur {
        steps += 1;
        if steps > MAX_ANCESTOR_STEPS {
            break;
        }
        let sib_tag = read_opt_string_prop(scope, sib, "tagName")?.unwrap_or_default();
        if sib_tag.eq_ignore_ascii_case("SUMMARY") {
            return Ok(!sib.strict_equals(child.into()));
        }
        cur = safe_get_prop(scope, sib, "nextElementSibling")?
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    }
    Ok(true)
}

fn is_hidden_by_style_or_ancestor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    include_opacity_zero: bool,
) -> Result<bool, ExtractError> {
    let mut cur = Some(el);
    let mut is_self = true;
    let mut steps = 0usize;

    while let Some(node) = cur {
        steps += 1;
        if steps > MAX_ANCESTOR_STEPS {
            break;
        }
        let hidden_here = {
            v8::scope!(let step_scope, scope);
            if has_hidden_attr(step_scope, node)? {
                true
            } else if let Some(style) = get_computed_style(step_scope, node)? {
                let display_none = style_prop(step_scope, style, "display")?
                    .is_some_and(|d| d.trim().eq_ignore_ascii_case("none"));
                let opacity_zero = include_opacity_zero
                    && style_prop(step_scope, style, "opacity")?
                        .and_then(|o| o.trim().parse::<f64>().ok())
                        .is_some_and(|op| op <= 0.0);
                let vis_hidden = is_self
                    && style_prop(step_scope, style, "visibility")?.is_some_and(|v| {
                        matches!(
                            v.trim().to_ascii_lowercase().as_str(),
                            "hidden" | "collapse"
                        )
                    });
                display_none || opacity_zero || vis_hidden
            } else {
                false
            }
        };
        if hidden_here {
            return Ok(true);
        }
        is_self = false;
        let next = parent_or_shadow_host(scope, node)?;
        if let Some(parent) = next
            && is_hidden_by_closed_details(scope, node, parent)?
        {
            return Ok(true);
        }
        cur = next;
    }
    Ok(false)
}

fn quantize_coord(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let q = (v * 10_000.0).round() / 10_000.0;
    if q == 0.0 { 0.0 } else { q }
}

fn read_raw_bounding_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Result<Option<(f64, f64, f64, f64)>, ExtractError> {
    let Some(fn_val) = safe_get_prop(scope, el, "getBoundingClientRect")?
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return Ok(None);
    };
    v8::tc_scope!(let tc, scope);
    let Some(res) = fn_val.call(tc, el.into(), &[]) else {
        if tc.has_terminated() {
            return Err(terminated_err());
        }
        return Ok(None);
    };
    let Ok(rect) = v8::Local::<v8::Object>::try_from(res) else {
        return Ok(None);
    };
    let x = safe_get_prop(tc, rect, "left")?
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0);
    let y = safe_get_prop(tc, rect, "top")?
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0);
    let w = safe_get_prop(tc, rect, "width")?
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0);
    let h = safe_get_prop(tc, rect, "height")?
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0);
    Ok(Some((
        quantize_coord(x),
        quantize_coord(y),
        quantize_coord(w),
        quantize_coord(h),
    )))
}

pub(super) fn is_element_visible<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Result<bool, ExtractError> {
    if !is_connected(scope, el)? || is_hidden_by_style_or_ancestor(scope, el, true)? {
        return Ok(false);
    }
    Ok(read_raw_bounding_rect(scope, el)?.is_some_and(|(_, _, w, h)| w > 0.0 && h > 0.0))
}

pub(super) fn read_visible_bounding_box<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Result<Option<(f64, f64, f64, f64)>, ExtractError> {
    if !is_connected(scope, el)? || is_hidden_by_style_or_ancestor(scope, el, false)? {
        return Ok(None);
    }
    let Some((x, y, w, h)) = read_raw_bounding_rect(scope, el)? else {
        return Ok(None);
    };
    if w <= 0.0 || h <= 0.0 {
        return Ok(None);
    }
    Ok(Some((x, y, w, h)))
}

pub(super) fn read_visible_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Result<String, ExtractError> {
    if let Some(nid) = try_node_id(scope, el.into())
        && let Some(text) = with_dom(scope, |dom| {
            extract_node_visible_text(dom, NodeId::from_raw(nid))
        })
    {
        return Ok(text);
    }
    Ok(read_opt_string_prop(scope, el, "textContent")?
        .map(|s| s.trim().to_string())
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::Page;
    use crate::stealth::presets;

    #[tokio::test]
    async fn shadow_child_visibility_crosses_shadow_root_host_boundary() {
        let html = r#"<!doctype html>
<html><head><style>
  .host-none { display: none; }
  .host-opacity { opacity: 0; width: 200px; height: 40px; }
  .host-visible { display: block; width: 200px; height: 40px; }
</style></head><body>
  <div id="h-none" class="host-none"></div>
  <div id="h-op" class="host-opacity"></div>
  <div id="h-attr" hidden style="width:200px;height:40px;"></div>
  <div id="h-vis" class="host-visible"></div>
</body></html>"#;
        let mut page = Page::from_html(html, Some(presets::chrome_160_macos()))
            .await
            .expect("page");
        page.evaluate(
            r#"(() => {
                for (const id of ['h-none', 'h-op', 'h-attr', 'h-vis']) {
                    const host = document.getElementById(id);
                    const sr = host.attachShadow({ mode: 'open' });
                    const inner = document.createElement('div');
                    inner.style.display = 'block';
                    inner.style.width = '80px';
                    inner.style.height = '20px';
                    inner.textContent = id;
                    inner.getBoundingClientRect = () => ({ left: 0, top: 0, width: 80, height: 20 });
                    sr.appendChild(inner);
                }
            })()"#,
        )
        .expect("attach shadow children");

        fn check_shadow_child<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            doc: v8::Local<'s, v8::Object>,
            host_sel: &str,
        ) -> (bool, bool) {
            let host = query_first_on(scope, doc, host_sel).unwrap().unwrap();
            let sr = safe_get_prop(scope, host, "shadowRoot")
                .unwrap()
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                .unwrap();
            let child = query_first_on(scope, sr, "div").unwrap().unwrap();
            // Confirm we truly crossed a ShadowRoot boundary (parentElement is null).
            let pe = safe_get_prop(scope, child, "parentElement").unwrap();
            assert!(pe.is_none_or(|v| v.is_null_or_undefined()));
            let crossed = parent_or_shadow_host(scope, child).unwrap().unwrap();
            assert!(crossed.strict_equals(host.into()));
            let hidden = is_hidden_by_style_or_ancestor(scope, child, true).unwrap();
            let visible = is_element_visible(scope, child).unwrap();
            (hidden, visible)
        }

        let (r_none, r_op, r_attr, r_vis) = page.event_loop().runtime_mut().with_scope(|scope| {
            let global = scope.get_current_context().global(scope);
            let doc = safe_get_prop(scope, global, "document")
                .unwrap()
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                .unwrap();
            (
                check_shadow_child(scope, doc, "#h-none"),
                check_shadow_child(scope, doc, "#h-op"),
                check_shadow_child(scope, doc, "#h-attr"),
                check_shadow_child(scope, doc, "#h-vis"),
            )
        });

        assert_eq!(
            r_none,
            (true, false),
            "display:none host hides shadow child"
        );
        assert_eq!(r_op, (true, false), "opacity:0 host hides shadow child");
        assert_eq!(r_attr, (true, false), "[hidden] host hides shadow child");
        assert_eq!(r_vis, (false, true), "visible host shows shadow child");
    }
}
