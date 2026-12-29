//! Native V8 `Range` constructor, constants, boundary setters, comparison
//! methods, and layout geometry (`getClientRects`, `getBoundingClientRect`)
//! per W3C DOM §5.5 (`[Exposed=Window]`).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::abstract_range::{
    new_range, read_endpoints, set_endpoints, validate_range_boundary, RangeState, PRIV_RANGE_END,
    PRIV_RANGE_SELECTED, PRIV_RANGE_START,
};
use super::dom_helpers::{
    common_ancestor, compare_boundary, get_document, node_children, node_index, node_length,
    node_parent, read_node_type, rect_for_element, require_node, to_webidl_u32,
};
use super::range_dom::{
    range_clone_contents, range_create_contextual_fragment, range_delete_contents,
    range_extract_contents, range_insert_node, range_surround_contents, range_to_string,
};
use super::rect_list::new_dom_rect_list;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, require_construct_call, set_private, throw_dom_exception,
    throw_type_error, InterfaceBuilder,
};
use crate::js_runtime::webidl::geometry::new_dom_rect;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

fn range_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Range") {
        return;
    }
    let this = args.this();
    if let Some(doc) = get_document(scope) {
        set_private(scope, this, PRIV_RANGE_START, doc.into());
        set_private(scope, this, PRIV_RANGE_END, doc.into());
    }
    let state = Rc::new(RefCell::new(RangeState {
        start_offset: 0,
        end_offset: 0,
    }));
    WebIdlStore::wrap(scope, this, InterfaceId::Range, state);
}

fn range_get_common_ancestor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(ep) = read_endpoints(scope, args.this()) else {
        rv.set_null();
        return;
    };
    match common_ancestor(scope, ep.start_node, ep.end_node) {
        Ok(Some(anc)) => rv.set(anc.into()),
        Ok(None) => rv.set(ep.start_node.into()),
        Err(()) => {}
    }
}

fn set_start_internal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    node: v8::Local<'s, v8::Object>,
    node_type: u32,
    offset: u32,
    caller: &str,
) -> Result<(), ()> {
    validate_range_boundary(scope, node, node_type, offset, caller)?;
    let (end_node, end_offset) = match read_endpoints(scope, range) {
        Some(ep) => {
            let cmp = compare_boundary(scope, node, offset, ep.end_node, ep.end_offset)?;
            if cmp.is_none() || cmp == Some(1) {
                (node, offset)
            } else {
                (ep.end_node, ep.end_offset)
            }
        }
        None => (node, offset),
    };
    set_endpoints(scope, range, node, offset, end_node, end_offset, None);
    Ok(())
}

fn set_end_internal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    node: v8::Local<'s, v8::Object>,
    node_type: u32,
    offset: u32,
    caller: &str,
) -> Result<(), ()> {
    validate_range_boundary(scope, node, node_type, offset, caller)?;
    let (start_node, start_offset) = match read_endpoints(scope, range) {
        Some(ep) => {
            let cmp = compare_boundary(scope, node, offset, ep.start_node, ep.start_offset)?;
            if cmp.is_none() || cmp == Some(-1) {
                (node, offset)
            } else {
                (ep.start_node, ep.start_offset)
            }
        }
        None => (node, offset),
    };
    set_endpoints(scope, range, start_node, start_offset, node, offset, None);
    Ok(())
}

fn range_set_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'setStart' on 'Range'";
    if args.length() < 2 {
        throw_type_error(scope, &format!("{caller}: 2 arguments required."));
        return;
    }
    let Ok((node, nt)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    let Ok(offset) = to_webidl_u32(scope, args.get(1)) else {
        return;
    };
    let _ = set_start_internal(scope, args.this(), node, nt, offset, caller);
}

fn range_set_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'setEnd' on 'Range'";
    if args.length() < 2 {
        throw_type_error(scope, &format!("{caller}: 2 arguments required."));
        return;
    }
    let Ok((node, nt)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    let Ok(offset) = to_webidl_u32(scope, args.get(1)) else {
        return;
    };
    let _ = set_end_internal(scope, args.this(), node, nt, offset, caller);
}

fn range_set_relative<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    is_start: bool,
    after: bool,
    method: &str,
) {
    let caller = format!("Failed to execute '{method}' on 'Range'");
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Ok((node, _)) = require_node(scope, args.get(0), &caller, "parameter 1") else {
        return;
    };
    let Ok(parent_opt) = node_parent(scope, node) else {
        return;
    };
    let Some(parent) = parent_opt else {
        throw_dom_exception(
            scope,
            &format!("{caller}: the given Node has no parent."),
            "InvalidNodeTypeError",
        );
        return;
    };
    let Ok(parent_nt) = read_node_type(scope, parent) else {
        return;
    };
    let Ok(idx) = node_index(scope, node) else {
        return;
    };
    let offset = if after { idx.saturating_add(1) } else { idx };
    if is_start {
        let _ = set_start_internal(scope, args.this(), parent, parent_nt, offset, &caller);
    } else {
        let _ = set_end_internal(scope, args.this(), parent, parent_nt, offset, &caller);
    }
}

fn range_set_start_before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    range_set_relative(scope, &args, true, false, "setStartBefore");
}
fn range_set_start_after<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    range_set_relative(scope, &args, true, true, "setStartAfter");
}
fn range_set_end_before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    range_set_relative(scope, &args, false, false, "setEndBefore");
}
fn range_set_end_after<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    range_set_relative(scope, &args, false, true, "setEndAfter");
}

fn range_collapse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let to_start = args.length() >= 1 && args.get(0).boolean_value(scope);
    let this = args.this();
    let Some(ep) = read_endpoints(scope, this) else {
        return;
    };
    if to_start {
        set_endpoints(
            scope,
            this,
            ep.start_node,
            ep.start_offset,
            ep.start_node,
            ep.start_offset,
            None,
        );
    } else {
        set_endpoints(
            scope,
            this,
            ep.end_node,
            ep.end_offset,
            ep.end_node,
            ep.end_offset,
            None,
        );
    }
}

fn range_select_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'selectNode' on 'Range'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Ok((node, _)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    let Ok(parent_opt) = node_parent(scope, node) else {
        return;
    };
    let Some(parent) = parent_opt else {
        throw_dom_exception(
            scope,
            &format!("{caller}: the given Node has no parent."),
            "InvalidNodeTypeError",
        );
        return;
    };
    let Ok(idx) = node_index(scope, node) else {
        return;
    };
    set_endpoints(
        scope,
        args.this(),
        parent,
        idx,
        parent,
        idx.saturating_add(1),
        Some(node),
    );
}

fn range_select_node_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'selectNodeContents' on 'Range'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Ok((node, nt)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    if nt == 10 {
        throw_dom_exception(
            scope,
            &format!("{caller}: The given node is a DocumentType node."),
            "InvalidNodeTypeError",
        );
        return;
    }
    let Ok(len) = node_length(scope, node) else {
        return;
    };
    set_endpoints(scope, args.this(), node, 0, node, len, Some(node));
}

fn range_compare_boundary_points<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'compareBoundaryPoints' on 'Range'";
    if args.length() < 2 {
        throw_type_error(scope, &format!("{caller}: 2 arguments required."));
        return;
    }
    let Ok(how) = to_webidl_u32(scope, args.get(0)) else {
        return;
    };
    let src_val = args.get(1);
    if !WebIdlStore::is_instance(scope, src_val, InterfaceId::Range) {
        throw_type_error(
            scope,
            &format!("{caller}: parameter 2 is not of type 'Range'."),
        );
        return;
    }
    let Ok(src_obj) = v8::Local::<v8::Object>::try_from(src_val) else {
        return;
    };
    if how > 3 {
        throw_dom_exception(
            scope,
            &format!("{caller}: The comparison method provided must be one of START_TO_START, START_TO_END, END_TO_END, or END_TO_START."),
            "NotSupportedError",
        );
        return;
    }
    let Some(a) = read_endpoints(scope, args.this()) else {
        return;
    };
    let Some(b) = read_endpoints(scope, src_obj) else {
        return;
    };
    // Per W3C DOM §5.5:
    // 0 START_TO_START: (this.start, source.start)
    // 1 START_TO_END:   (this.end,   source.start)
    // 2 END_TO_END:     (this.end,   source.end)
    // 3 END_TO_START:   (this.start, source.end)
    let (node_a, off_a, node_b, off_b) = match how {
        0 => (a.start_node, a.start_offset, b.start_node, b.start_offset),
        1 => (a.end_node, a.end_offset, b.start_node, b.start_offset),
        2 => (a.end_node, a.end_offset, b.end_node, b.end_offset),
        _ => (a.start_node, a.start_offset, b.end_node, b.end_offset),
    };
    match compare_boundary(scope, node_a, off_a, node_b, off_b) {
        Ok(Some(ord)) => rv.set_int32(ord),
        Ok(None) => throw_dom_exception(
            scope,
            &format!("{caller}: The two ranges are in different root trees."),
            "WrongDocumentError",
        ),
        Err(()) => {}
    }
}

fn range_compare_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'comparePoint' on 'Range'";
    if args.length() < 2 {
        throw_type_error(scope, &format!("{caller}: 2 arguments required."));
        return;
    }
    let Ok((node, nt)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    let Ok(offset) = to_webidl_u32(scope, args.get(1)) else {
        return;
    };
    let Some(ep) = read_endpoints(scope, args.this()) else {
        return;
    };
    let Ok(cmp_start) = compare_boundary(scope, node, offset, ep.start_node, ep.start_offset)
    else {
        return;
    };
    let Some(cs) = cmp_start else {
        throw_dom_exception(
            scope,
            &format!("{caller}: The given node is not in the same root tree as the Range."),
            "WrongDocumentError",
        );
        return;
    };
    if validate_range_boundary(scope, node, nt, offset, caller).is_err() {
        return;
    }
    if cs < 0 {
        rv.set_int32(-1);
        return;
    }
    let Ok(cmp_end) = compare_boundary(scope, node, offset, ep.end_node, ep.end_offset) else {
        return;
    };
    if cmp_end.unwrap_or(0) > 0 {
        rv.set_int32(1);
    } else {
        rv.set_int32(0);
    }
}

fn range_is_point_in_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'isPointInRange' on 'Range'";
    if args.length() < 2 {
        throw_type_error(scope, &format!("{caller}: 2 arguments required."));
        return;
    }
    let Ok((node, nt)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    let Ok(offset) = to_webidl_u32(scope, args.get(1)) else {
        return;
    };
    let Some(ep) = read_endpoints(scope, args.this()) else {
        return;
    };
    let Ok(cmp_start) = compare_boundary(scope, node, offset, ep.start_node, ep.start_offset)
    else {
        return;
    };
    let Some(cs) = cmp_start else {
        rv.set_bool(false);
        return;
    };
    if validate_range_boundary(scope, node, nt, offset, caller).is_err() {
        return;
    }
    if cs < 0 {
        rv.set_bool(false);
        return;
    }
    let Ok(cmp_end) = compare_boundary(scope, node, offset, ep.end_node, ep.end_offset) else {
        return;
    };
    rv.set_bool(cmp_end.unwrap_or(1) <= 0);
}

fn range_intersects_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'intersectsNode' on 'Range'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Ok((node, _)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    let Some(ep) = read_endpoints(scope, args.this()) else {
        return;
    };
    let Ok(same_root) = common_ancestor(scope, node, ep.start_node) else {
        return;
    };
    if same_root.is_none() {
        rv.set_bool(false);
        return;
    }
    let Ok(parent_opt) = node_parent(scope, node) else {
        return;
    };
    let Some(parent) = parent_opt else {
        rv.set_bool(true);
        return;
    };
    let Ok(idx) = node_index(scope, node) else {
        return;
    };
    let Ok(before_end) = compare_boundary(scope, parent, idx, ep.end_node, ep.end_offset) else {
        return;
    };
    let Ok(after_start) = compare_boundary(
        scope,
        parent,
        idx.saturating_add(1),
        ep.start_node,
        ep.start_offset,
    ) else {
        return;
    };
    rv.set_bool(before_end.unwrap_or(1) < 0 && after_start.unwrap_or(-1) > 0);
}

fn range_clone_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(cloned) = new_range(scope) else {
        return;
    };
    if let Some(ep) = read_endpoints(scope, this) {
        let sel = get_private(scope, this, PRIV_RANGE_SELECTED)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
        set_endpoints(
            scope,
            cloned,
            ep.start_node,
            ep.start_offset,
            ep.end_node,
            ep.end_offset,
            sel,
        );
    }
    rv.set(cloned.into());
}

fn range_noop<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    // `detach()` (W3C DOM §5.5) and Chrome's legacy `expand()` are no-ops.
}

fn collect_range_rects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let mut rects = Vec::new();
    let parent_el_rect = |scope: &mut v8::PinScope<'s, '_>, node: v8::Local<v8::Object>| {
        let pe = get_prop(scope, node, "parentElement")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
        rect_for_element(scope, pe)
    };

    if let Some(sel_val) = get_private(scope, range, PRIV_RANGE_SELECTED) {
        if let Ok(sel) = v8::Local::<v8::Object>::try_from(sel_val) {
            let nt = read_node_type(scope, sel).unwrap_or(0);
            if nt == 1 {
                if let Some(r) = rect_for_element(scope, sel) {
                    rects.push(r);
                }
                return rects;
            }
            if nt == 3 {
                if let Some(r) = parent_el_rect(scope, sel) {
                    rects.push(r);
                }
                return rects;
            }
        }
    }

    let Some(ep) = read_endpoints(scope, range) else {
        return rects;
    };
    let sc_nt = read_node_type(scope, ep.start_node).unwrap_or(0);
    if sc_nt == 3 {
        if let Some(r) = parent_el_rect(scope, ep.start_node) {
            rects.push(r);
        }
        return rects;
    }
    if ep.start_node == ep.end_node {
        if let Ok(kids) = node_children(scope, ep.start_node) {
            let s = (ep.start_offset as usize).min(kids.len());
            let e = (ep.end_offset as usize).min(kids.len());
            for &child in &kids[s..e] {
                let cnt = read_node_type(scope, child).unwrap_or(0);
                let maybe_r = if cnt == 1 {
                    rect_for_element(scope, child)
                } else if cnt == 3 {
                    parent_el_rect(scope, child)
                } else {
                    None
                };
                if let Some(r) = maybe_r {
                    rects.push(r);
                }
            }
            if !rects.is_empty() {
                return rects;
            }
        }
    }
    if sc_nt == 1 {
        if let Some(r) = rect_for_element(scope, ep.start_node) {
            rects.push(r);
        }
    }
    rects
}

fn range_get_client_rects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let rects = collect_range_rects(scope, args.this());
    if let Some(list) = new_dom_rect_list(scope, &rects) {
        rv.set(list.into());
    }
}

fn range_get_bounding_client_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let rects = collect_range_rects(scope, args.this());
    if rects.is_empty() {
        if let Some(r) = new_dom_rect(scope, 0.0, 0.0, 0.0, 0.0) {
            rv.set(r.into());
        }
        return;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for r in rects {
        let left = get_prop(scope, r, "left")
            .and_then(|v| v.number_value(scope))
            .unwrap_or(0.0);
        let top = get_prop(scope, r, "top")
            .and_then(|v| v.number_value(scope))
            .unwrap_or(0.0);
        let right = get_prop(scope, r, "right")
            .and_then(|v| v.number_value(scope))
            .unwrap_or(0.0);
        let bottom = get_prop(scope, r, "bottom")
            .and_then(|v| v.number_value(scope))
            .unwrap_or(0.0);
        if left < min_x {
            min_x = left;
        }
        if top < min_y {
            min_y = top;
        }
        if right > max_x {
            max_x = right;
        }
        if bottom > max_y {
            max_y = bottom;
        }
    }
    if let Some(out) = new_dom_rect(
        scope,
        min_x,
        min_y,
        (max_x - min_x).max(0.0),
        (max_y - min_y).max(0.0),
    ) {
        rv.set(out.into());
    }
}

/// Install `Range` into the current Window context.
pub(super) fn install_range(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Range, range_ctor, 0)
        .inherit(InterfaceId::AbstractRange)
        .constant_u32("START_TO_START", 0)
        .constant_u32("START_TO_END", 1)
        .constant_u32("END_TO_END", 2)
        .constant_u32("END_TO_START", 3)
        .getter("commonAncestorContainer", range_get_common_ancestor)
        .method("setStart", range_set_start, 2)
        .method("setEnd", range_set_end, 2)
        .method("setStartBefore", range_set_start_before, 1)
        .method("setStartAfter", range_set_start_after, 1)
        .method("setEndBefore", range_set_end_before, 1)
        .method("setEndAfter", range_set_end_after, 1)
        .method("collapse", range_collapse, 0)
        .method("selectNode", range_select_node, 1)
        .method("selectNodeContents", range_select_node_contents, 1)
        .method("compareBoundaryPoints", range_compare_boundary_points, 2)
        .method("deleteContents", range_delete_contents, 0)
        .method("extractContents", range_extract_contents, 0)
        .method("cloneContents", range_clone_contents, 0)
        .method("insertNode", range_insert_node, 1)
        .method("surroundContents", range_surround_contents, 1)
        .method("cloneRange", range_clone_range, 0)
        .method("detach", range_noop, 0)
        .method("expand", range_noop, 0)
        .method("isPointInRange", range_is_point_in_range, 2)
        .method("comparePoint", range_compare_point, 2)
        .method("intersectsNode", range_intersects_node, 1)
        .method(
            "createContextualFragment",
            range_create_contextual_fragment,
            1,
        )
        .method("getClientRects", range_get_client_rects, 0)
        .method("getBoundingClientRect", range_get_bounding_client_rect, 0)
        .method("toString", range_to_string, 0)
        .finish();
}
