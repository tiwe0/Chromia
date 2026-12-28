//! Prototype method callbacks for native `Selection` (W3C Selection API):
//! `getRangeAt`, `addRange`, `removeRange`, `removeAllRanges`/`empty`,
//! `collapse`/`setPosition`, `collapseToStart`/`End`, `extend`,
//! `setBaseAndExtent`, `selectAllChildren`, `deleteFromDocument`,
//! `containsNode`, `getComposedRanges`, `modify`, and `toString`.

use deno_core::v8;

use super::abstract_range::{
    new_range, new_static_range, read_endpoints, set_endpoints, validate_range_boundary,
};
use super::dom_helpers::{
    common_ancestor, compare_boundary, node_index, node_length, node_parent, require_node,
    to_webidl_u32,
};
use super::range_dom::{delete_range_contents, range_to_string_rust};
use super::selection::{
    active_range, clear_selection, read_anchor_focus, set_selection_range, SelectionDirection,
};
use crate::js_runtime::webidl::builder::{throw_dom_exception, throw_type_error, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) fn sel_get_range_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getRangeAt' on 'Selection': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(idx) = to_webidl_u32(scope, args.get(0)) else {
        return;
    };
    if idx == 0 {
        if let Some(range) = active_range(scope, args.this()) {
            rv.set(range.into());
            return;
        }
    }
    throw_dom_exception(
        scope,
        &format!("Failed to execute 'getRangeAt' on 'Selection': {idx} is not a valid index."),
        "IndexSizeError",
    );
}

pub(super) fn sel_add_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'addRange' on 'Selection'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let val = args.get(0);
    if !WebIdlStore::is_instance(scope, val, InterfaceId::Range) {
        throw_type_error(
            scope,
            &format!("{caller}: parameter 1 is not of type 'Range'."),
        );
        return;
    }
    let Ok(range) = v8::Local::<v8::Object>::try_from(val) else {
        return;
    };
    let this = args.this();
    // Chrome supports a single range per Selection; ignore addRange when one is already active.
    if active_range(scope, this).is_none() {
        set_selection_range(scope, this, range, SelectionDirection::Forward);
    }
}

pub(super) fn sel_remove_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'removeRange' on 'Selection'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let val = args.get(0);
    if !WebIdlStore::is_instance(scope, val, InterfaceId::Range) {
        throw_type_error(
            scope,
            &format!("{caller}: parameter 1 is not of type 'Range'."),
        );
        return;
    }
    let this = args.this();
    if let Some(cur) = active_range(scope, this) {
        if v8::Local::<v8::Value>::from(cur) == val {
            clear_selection(scope, this);
            return;
        }
    }
    throw_dom_exception(
        scope,
        &format!("{caller}: The given Range is not in the Selection."),
        "NotFoundError",
    );
}

pub(super) fn sel_remove_all_ranges<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    clear_selection(scope, args.this());
}

pub(super) fn sel_collapse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'collapse' on 'Selection'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let node_arg = args.get(0);
    if node_arg.is_null_or_undefined() {
        clear_selection(scope, args.this());
        return;
    }
    let Ok((node, nt)) = require_node(scope, node_arg, caller, "parameter 1") else {
        return;
    };
    let offset = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Ok(o) = to_webidl_u32(scope, args.get(1)) else {
            return;
        };
        o
    } else {
        0
    };
    if validate_range_boundary(scope, node, nt, offset, caller).is_err() {
        return;
    }
    let Some(range) = new_range(scope) else {
        return;
    };
    set_endpoints(scope, range, node, offset, node, offset, None);
    set_selection_range(scope, args.this(), range, SelectionDirection::None);
}

fn sel_collapse_to_edge(
    scope: &mut v8::PinScope,
    sel: v8::Local<v8::Object>,
    to_start: bool,
    method: &str,
) {
    let Some(range) = active_range(scope, sel) else {
        throw_dom_exception(
            scope,
            &format!("Failed to execute '{method}' on 'Selection': there is no selection."),
            "InvalidStateError",
        );
        return;
    };
    let Some(ep) = read_endpoints(scope, range) else {
        return;
    };
    let (node, off) = if to_start {
        (ep.start_node, ep.start_offset)
    } else {
        (ep.end_node, ep.end_offset)
    };
    let Some(fresh) = new_range(scope) else {
        return;
    };
    set_endpoints(scope, fresh, node, off, node, off, None);
    set_selection_range(scope, sel, fresh, SelectionDirection::None);
}

pub(super) fn sel_collapse_to_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    sel_collapse_to_edge(scope, args.this(), true, "collapseToStart");
}

pub(super) fn sel_collapse_to_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    sel_collapse_to_edge(scope, args.this(), false, "collapseToEnd");
}

pub(super) fn sel_extend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'extend' on 'Selection'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Ok((node, nt)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    let offset = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Ok(o) = to_webidl_u32(scope, args.get(1)) else {
            return;
        };
        o
    } else {
        0
    };
    let this = args.this();
    let Some(af) = read_anchor_focus(scope, this) else {
        throw_dom_exception(
            scope,
            &format!("{caller}: There is no range to extend."),
            "InvalidStateError",
        );
        return;
    };
    if validate_range_boundary(scope, node, nt, offset, caller).is_err() {
        return;
    }
    let Some(fresh) = new_range(scope) else {
        return;
    };
    let Ok(cmp) = compare_boundary(scope, af.anchor_node, af.anchor_offset, node, offset) else {
        return;
    };
    match cmp {
        None => {
            set_endpoints(scope, fresh, node, offset, node, offset, None);
            set_selection_range(scope, this, fresh, SelectionDirection::None);
        }
        Some(c) if c <= 0 => {
            set_endpoints(
                scope,
                fresh,
                af.anchor_node,
                af.anchor_offset,
                node,
                offset,
                None,
            );
            let dir = if c == 0 {
                SelectionDirection::None
            } else {
                SelectionDirection::Forward
            };
            set_selection_range(scope, this, fresh, dir);
        }
        Some(_) => {
            set_endpoints(
                scope,
                fresh,
                node,
                offset,
                af.anchor_node,
                af.anchor_offset,
                None,
            );
            set_selection_range(scope, this, fresh, SelectionDirection::Backward);
        }
    }
}

pub(super) fn sel_set_base_and_extent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'setBaseAndExtent' on 'Selection'";
    if args.length() < 4 {
        throw_type_error(scope, &format!("{caller}: 4 arguments required."));
        return;
    }
    let Ok((a_node, a_nt)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    let Ok(a_off) = to_webidl_u32(scope, args.get(1)) else {
        return;
    };
    let Ok((f_node, f_nt)) = require_node(scope, args.get(2), caller, "parameter 3") else {
        return;
    };
    let Ok(f_off) = to_webidl_u32(scope, args.get(3)) else {
        return;
    };
    if validate_range_boundary(scope, a_node, a_nt, a_off, caller).is_err()
        || validate_range_boundary(scope, f_node, f_nt, f_off, caller).is_err()
    {
        return;
    }
    let Ok(cmp) = compare_boundary(scope, a_node, a_off, f_node, f_off) else {
        return;
    };
    let Some(ord) = cmp else {
        return;
    };
    let Some(fresh) = new_range(scope) else {
        return;
    };
    if ord <= 0 {
        set_endpoints(scope, fresh, a_node, a_off, f_node, f_off, None);
        let dir = if ord == 0 {
            SelectionDirection::None
        } else {
            SelectionDirection::Forward
        };
        set_selection_range(scope, args.this(), fresh, dir);
    } else {
        set_endpoints(scope, fresh, f_node, f_off, a_node, a_off, None);
        set_selection_range(scope, args.this(), fresh, SelectionDirection::Backward);
    }
}

pub(super) fn sel_select_all_children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'selectAllChildren' on 'Selection'";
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
    let Some(fresh) = new_range(scope) else {
        return;
    };
    set_endpoints(scope, fresh, node, 0, node, len, Some(node));
    let dir = if len == 0 {
        SelectionDirection::None
    } else {
        SelectionDirection::Forward
    };
    set_selection_range(scope, args.this(), fresh, dir);
}

pub(super) fn sel_delete_from_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(range) = active_range(scope, args.this()) {
        let _ = delete_range_contents(scope, range);
    }
}

pub(super) fn sel_contains_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'containsNode' on 'Selection'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Ok((node, _)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    let allow_partial = args.length() >= 2 && args.get(1).boolean_value(scope);
    let Some(range) = active_range(scope, args.this()) else {
        rv.set_bool(false);
        return;
    };
    let Some(ep) = read_endpoints(scope, range) else {
        rv.set_bool(false);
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
        rv.set_bool(allow_partial);
        return;
    };
    let Ok(idx) = node_index(scope, node) else {
        return;
    };
    let Ok(start_to_before) = compare_boundary(scope, parent, idx, ep.start_node, ep.start_offset)
    else {
        return;
    };
    let Ok(after_to_end) = compare_boundary(
        scope,
        parent,
        idx.saturating_add(1),
        ep.end_node,
        ep.end_offset,
    ) else {
        return;
    };
    if !allow_partial {
        rv.set_bool(start_to_before.unwrap_or(-1) >= 0 && after_to_end.unwrap_or(1) <= 0);
        return;
    }
    let Ok(before_to_end) = compare_boundary(scope, parent, idx, ep.end_node, ep.end_offset) else {
        return;
    };
    let Ok(after_to_start) = compare_boundary(
        scope,
        parent,
        idx.saturating_add(1),
        ep.start_node,
        ep.start_offset,
    ) else {
        return;
    };
    rv.set_bool(before_to_end.unwrap_or(1) < 0 && after_to_start.unwrap_or(-1) > 0);
}

pub(super) fn sel_get_composed_ranges<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(range) = active_range(scope, args.this()) {
        if let Some(ep) = read_endpoints(scope, range) {
            if let Some(sr) = new_static_range(
                scope,
                ep.start_node,
                ep.start_offset,
                ep.end_node,
                ep.end_offset,
            ) {
                let arr = v8::Array::new_with_elements(scope, &[sr.into()]);
                rv.set(arr.into());
                return;
            }
        }
    }
    rv.set(v8::Array::new(scope, 0).into());
}

pub(super) fn sel_modify<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    // Non-standard Chrome legacy method; safe no-op without layout caret engine.
}

pub(super) fn sel_to_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let text = match active_range(scope, args.this()) {
        Some(range) => match range_to_string_rust(scope, range) {
            Ok(s) => s,
            Err(()) => return,
        },
        None => String::new(),
    };
    if let Some(s) = v8_str(scope, &text) {
        rv.set(s.into());
    }
}
