//! Exception-propagating JS DOM node helpers, tree traversal, and W3C DOM §5.1
//! boundary-point comparison for native `AbstractRange`, `StaticRange`,
//! `Range`, and `Selection`.
//!
//! All helpers operate on JS `Node` objects transparently (working seamlessly
//! with both `dom_bootstrap.js` Nodes and future Wave 3B native V8 Nodes) and
//! return `Err(())` immediately whenever a JS getter/coercion throws.

use deno_core::v8;

use crate::js_runtime::webidl::builder::{get_prop, throw_type_error, to_rust_string, v8_str};

/// Maximum DOM tree depth traversed before stopping defensively.
pub(super) const MAX_TREE_DEPTH: usize = 2048;

/// Read `obj[key]`, returning `Err(())` if property lookup threw a JS exception.
pub(super) fn try_get_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, ()> {
    let k = v8_str(scope, key).ok_or(())?;
    obj.get(scope, k.into()).ok_or(())
}

/// Invoke `obj[method](args...)`, returning `Err(())` if lookup threw or the
/// call threw. Returns `Ok(None)` if `obj[method]` is not callable.
pub(super) fn call_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    method: &str,
    args: &[v8::Local<v8::Value>],
) -> Result<Option<v8::Local<'s, v8::Value>>, ()> {
    let prop = try_get_prop(scope, obj, method)?;
    let Ok(func) = v8::Local::<v8::Function>::try_from(prop) else {
        return Ok(None);
    };
    func.call(scope, obj.into(), args).map(Some).ok_or(())
}

/// Read `globalThis.document` as an `Object`, if available.
pub(super) fn get_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let doc = get_prop(scope, global, "document")?;
    v8::Local::<v8::Object>::try_from(doc).ok()
}

/// Return `Ok(Some((node_obj, node_type)))` if `val` is a DOM `Node` (an object
/// with numeric `nodeType` in `1..=12`), `Ok(None)` if not a node, or `Err(())`
/// if reading `nodeType` threw a JS exception.
pub(super) fn try_as_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Result<Option<(v8::Local<'s, v8::Object>, u32)>, ()> {
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return Ok(None);
    };
    let nt_val = try_get_prop(scope, obj, "nodeType")?;
    if !nt_val.is_number() {
        return Ok(None);
    }
    let Some(n) = nt_val.number_value(scope) else {
        return Err(());
    };
    if n.is_finite() && (1.0..=12.0).contains(&n) && n.fract() == 0.0 {
        Ok(Some((obj, n as u32)))
    } else {
        Ok(None)
    }
}

/// Validate that `val` is a DOM `Node`, throwing `TypeError` otherwise.
pub(super) fn require_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    caller: &str,
    param_desc: &str,
) -> Result<(v8::Local<'s, v8::Object>, u32), ()> {
    match try_as_node(scope, val)? {
        Some(pair) => Ok(pair),
        None => {
            throw_type_error(
                scope,
                &format!("{caller}: {param_desc} is not of type 'Node'."),
            );
            Err(())
        }
    }
}

/// Read `node.nodeType` (returns `0` if unavailable).
pub(super) fn read_node_type(
    scope: &mut v8::PinScope,
    node: v8::Local<v8::Object>,
) -> Result<u32, ()> {
    let nt = try_get_prop(scope, node, "nodeType")?;
    if !nt.is_number() {
        return Ok(0);
    }
    let n = nt.number_value(scope).ok_or(())?;
    if n.is_finite() && n >= 0.0 {
        Ok(n as u32)
    } else {
        Ok(0)
    }
}

/// Read `node.parentNode` as `Option<Object>`.
pub(super) fn node_parent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<v8::Object>,
) -> Result<Option<v8::Local<'s, v8::Object>>, ()> {
    let p = try_get_prop(scope, node, "parentNode")?;
    if p.is_null() || p.is_undefined() {
        return Ok(None);
    }
    Ok(v8::Local::<v8::Object>::try_from(p).ok())
}

/// Read `node.previousSibling` as `Option<Object>`.
pub(super) fn node_prev_sibling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<v8::Object>,
) -> Result<Option<v8::Local<'s, v8::Object>>, ()> {
    let p = try_get_prop(scope, node, "previousSibling")?;
    if p.is_null() || p.is_undefined() {
        return Ok(None);
    }
    Ok(v8::Local::<v8::Object>::try_from(p).ok())
}

/// Read `node.childNodes` snapshot as a `Vec<Local<Object>>`.
pub(super) fn node_children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<v8::Object>,
) -> Result<Vec<v8::Local<'s, v8::Object>>, ()> {
    let cn_val = try_get_prop(scope, node, "childNodes")?;
    let Ok(cn_obj) = v8::Local::<v8::Object>::try_from(cn_val) else {
        return Ok(Vec::new());
    };
    let len_val = try_get_prop(scope, cn_obj, "length")?;
    let len = len_val.uint32_value(scope).unwrap_or(0);
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let item = cn_obj.get_index(scope, i).ok_or(())?;
        if let Ok(child) = v8::Local::<v8::Object>::try_from(item) {
            out.push(child);
        }
    }
    Ok(out)
}

/// Compute W3C DOM §4.2 `length` of `node`:
/// - `DocumentType` (10) / `Attr` (2) -> `0`
/// - `Text` (3) / `CDATA` (4) / `PI` (7) / `Comment` (8) -> UTF-16 length of `data`
/// - Otherwise -> number of children (`childNodes.length`).
pub(super) fn node_length(
    scope: &mut v8::PinScope,
    node: v8::Local<v8::Object>,
) -> Result<u32, ()> {
    let nt = read_node_type(scope, node)?;
    if nt == 10 || nt == 2 {
        return Ok(0);
    }
    if matches!(nt, 3 | 4 | 7 | 8) {
        let data_val = try_get_prop(scope, node, "data")?;
        if data_val.is_null() || data_val.is_undefined() {
            return Ok(0);
        }
        let s = data_val.to_string(scope).ok_or(())?;
        return Ok(s.length() as u32);
    }
    let cn_val = try_get_prop(scope, node, "childNodes")?;
    let Ok(cn_obj) = v8::Local::<v8::Object>::try_from(cn_val) else {
        return Ok(0);
    };
    let len_val = try_get_prop(scope, cn_obj, "length")?;
    Ok(len_val.uint32_value(scope).unwrap_or(0))
}

/// Compute W3C DOM §4.2 index of `node` among its parent's children.
pub(super) fn node_index(scope: &mut v8::PinScope, node: v8::Local<v8::Object>) -> Result<u32, ()> {
    let mut idx = 0u32;
    let mut cur = node_prev_sibling(scope, node)?;
    while let Some(prev) = cur {
        idx = idx.saturating_add(1);
        if idx as usize >= MAX_TREE_DEPTH * 8 {
            break;
        }
        cur = node_prev_sibling(scope, prev)?;
    }
    Ok(idx)
}

/// Collect inclusive ancestor chain from `node` up to its root (`[node, parent, ..., root]`).
pub(super) fn node_ancestors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> Result<Vec<v8::Local<'s, v8::Object>>, ()> {
    let mut chain = vec![node];
    let mut cur = node;
    for _ in 0..MAX_TREE_DEPTH {
        let Some(p) = node_parent(scope, cur)? else {
            break;
        };
        if p == cur {
            break;
        }
        chain.push(p);
        cur = p;
    }
    Ok(chain)
}

/// Return the deepest inclusive common ancestor of `a` and `b`, or `None` if they
/// live in disconnected trees.
pub(super) fn common_ancestor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    a: v8::Local<'s, v8::Object>,
    b: v8::Local<'s, v8::Object>,
) -> Result<Option<v8::Local<'s, v8::Object>>, ()> {
    if a == b {
        return Ok(Some(a));
    }
    let ca = node_ancestors(scope, a)?;
    let cb = node_ancestors(scope, b)?;
    let mut ia = ca.len();
    let mut ib = cb.len();
    let mut last: Option<v8::Local<'s, v8::Object>> = None;
    while ia > 0 && ib > 0 && ca[ia - 1] == cb[ib - 1] {
        last = Some(ca[ia - 1]);
        ia -= 1;
        ib -= 1;
    }
    Ok(last)
}

/// Compare two boundary points `(node_a, off_a)` and `(node_b, off_b)` per
/// W3C DOM §5.1 "position of boundary point A relative to boundary point B":
/// - `Ok(Some(-1))` if A is before B
/// - `Ok(Some(0))` if A equals B
/// - `Ok(Some(1))` if A is after B
/// - `Ok(None)` if `node_a` and `node_b` do not share a root.
pub(super) fn compare_boundary<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node_a: v8::Local<'s, v8::Object>,
    off_a: u32,
    node_b: v8::Local<'s, v8::Object>,
    off_b: u32,
) -> Result<Option<i32>, ()> {
    if node_a == node_b {
        return Ok(Some(match off_a.cmp(&off_b) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }));
    }

    let ca = node_ancestors(scope, node_a)?;
    let cb = node_ancestors(scope, node_b)?;
    if ca.last() != cb.last() {
        return Ok(None);
    }

    // Walk from the shared root down to the lowest common ancestor.
    let mut ia = ca.len();
    let mut ib = cb.len();
    while ia > 0 && ib > 0 && ca[ia - 1] == cb[ib - 1] {
        ia -= 1;
        ib -= 1;
    }

    // Case 1: node_a is an ancestor of node_b (ia == 0, ib > 0).
    // Child of node_a containing node_b is cb[ib - 1].
    if ia == 0 {
        let child_idx = node_index(scope, cb[ib - 1])?;
        return Ok(Some(if off_a <= child_idx { -1 } else { 1 }));
    }

    // Case 2: node_b is an ancestor of node_a (ib == 0, ia > 0).
    // Child of node_b containing node_a is ca[ia - 1].
    if ib == 0 {
        let child_idx = node_index(scope, ca[ia - 1])?;
        return Ok(Some(if child_idx < off_b { -1 } else { 1 }));
    }

    // Case 3: diverging siblings ca[ia - 1] and cb[ib - 1] under LCA.
    let idx_a = node_index(scope, ca[ia - 1])?;
    let idx_b = node_index(scope, cb[ib - 1])?;
    Ok(Some(if idx_a < idx_b { -1 } else { 1 }))
}

/// Convert a JS value to WebIDL `unsigned long` (`u32`), propagating exceptions.
pub(super) fn to_webidl_u32(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<u32, ()> {
    val.uint32_value(scope).ok_or(())
}

/// Read UTF-16 slice `[start..end]` of a `CharacterData` (`Text`/`Comment`)
/// node's `data`, clamped safely to its length.
pub(super) fn slice_character_data(
    scope: &mut v8::PinScope,
    node: v8::Local<v8::Object>,
    start: u32,
    end: u32,
) -> Result<String, ()> {
    let data_val = try_get_prop(scope, node, "data")?;
    if data_val.is_null() || data_val.is_undefined() {
        return Ok(String::new());
    }
    let Some(raw) = to_rust_string(scope, data_val) else {
        return Err(());
    };
    let units: Vec<u16> = raw.encode_utf16().collect();
    let s = (start as usize).min(units.len());
    let e = (end as usize).min(units.len());
    if e <= s {
        return Ok(String::new());
    }
    Ok(String::from_utf16_lossy(&units[s..e]))
}

/// Replace `node.data` with the text outside UTF-16 `[start..end]` (trying
/// `node.deleteData(start, count)` first, then direct `node.data = ...`).
pub(super) fn delete_character_data(
    scope: &mut v8::PinScope,
    node: v8::Local<v8::Object>,
    start: u32,
    count: u32,
) -> Result<(), ()> {
    if count == 0 {
        return Ok(());
    }
    let s_arg = v8::Integer::new_from_unsigned(scope, start);
    let c_arg = v8::Integer::new_from_unsigned(scope, count);
    if call_method(scope, node, "deleteData", &[s_arg.into(), c_arg.into()])?.is_some() {
        return Ok(());
    }
    let data_val = try_get_prop(scope, node, "data")?;
    let Some(raw) = to_rust_string(scope, data_val) else {
        return Err(());
    };
    let units: Vec<u16> = raw.encode_utf16().collect();
    let s = (start as usize).min(units.len());
    let e = s.saturating_add(count as usize).min(units.len());
    let mut kept = Vec::with_capacity(units.len().saturating_sub(e - s));
    kept.extend_from_slice(&units[..s]);
    kept.extend_from_slice(&units[e..]);
    let next = String::from_utf16_lossy(&kept);
    if let (Some(k), Some(v)) = (v8_str(scope, "data"), v8_str(scope, &next)) {
        let _ = node.set(scope, k.into(), v.into());
    }
    Ok(())
}

/// Convert `val` to a `DOMRect` object by calling `el.getBoundingClientRect()`
/// and normalizing into a native `DOMRect` via `webidl::geometry::new_dom_rect`.
pub(super) fn rect_for_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    v8::tc_scope!(let tc, scope);
    let val = call_method(tc, el, "getBoundingClientRect", &[]).ok()??;
    let obj = v8::Local::<v8::Object>::try_from(val).ok()?;
    let x = get_prop(tc, obj, "x")
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0);
    let y = get_prop(tc, obj, "y")
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0);
    let w = get_prop(tc, obj, "width")
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0);
    let h = get_prop(tc, obj, "height")
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0);
    crate::js_runtime::webidl::geometry::new_dom_rect(tc, x, y, w, h)
}
